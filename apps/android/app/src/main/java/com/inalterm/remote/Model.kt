package com.inalterm.remote

import android.content.Context
import android.os.Build
import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import org.json.JSONObject
import uniffi.inal_mobile.Connection
import uniffi.inal_mobile.Core
import uniffi.inal_mobile.MobileException
import uniffi.inal_mobile.RemoteTerminal
import uniffi.inal_mobile.Terminal
import uniffi.inal_mobile.TerminalListener
import uniffi.inal_mobile.TerminalsListener
import uniffi.inal_mobile.readPairLink

/** A computer this phone is paired with (kept in preferences; its token is in the [SecretStore]). */
data class Computer(val name: String, /** Where it is (from the pairing link), for `Core.connect`. */ val server: String)

/** Where a computer's connection stands, for the screens. */
sealed interface Phase {
    data object Idle : Phase
    data object Connecting : Phase

    /** Pairing: the six digits to compare with the computer's. */
    data class Pairing(val code: String) : Phase

    /** The PIN is needed (again); [message] says why when it was wrong or locked. */
    data class NeedsPin(val message: String?) : Phase
    data object Ready : Phase
    data class Failed(val message: String) : Phase
}

/** The app's state: the core, the paired computers and the one connection in use. */
class AppModel(context: Context) {
    private val app = context.applicationContext
    private val secrets = SecretStore(app)
    private val prefs = app.getSharedPreferences("app", Context.MODE_PRIVATE)

    val core: Core?
    val startError: String?
    var computers by mutableStateOf(loadComputers())
        private set

    /** The computer being shown, and its connection's phase. */
    var current by mutableStateOf<Computer?>(null)
    var phase by mutableStateOf<Phase>(Phase.Idle)
    var terminals by mutableStateOf<List<RemoteTerminal>>(emptyList())

    /** A pairing link opened from outside (the camera, a URL); the computers screen picks it up. */
    var pendingLink by mutableStateOf<String?>(null)

    private var connection: Connection? = null
    private var listener: TerminalsListener? = null

    init {
        var c: Core? = null
        var err: String? = null
        try {
            val name = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() } ?: Build.MODEL
            c = Core(secrets.deviceKey(), name)
        } catch (e: Throwable) {
            err = e.message ?: e.toString()
        }
        core = c
        startError = err
    }

    private fun loadComputers(): List<Computer> = try {
        val a = JSONArray(prefs.getString("computers", "[]"))
        (0 until a.length()).map { a.getJSONObject(it).let { o -> Computer(o.getString("name"), o.getString("server")) } }
    } catch (e: Exception) {
        emptyList()
    }

    private fun save() {
        val a = JSONArray()
        computers.forEach { a.put(JSONObject().put("name", it.name).put("server", it.server)) }
        prefs.edit().putString("computers", a.toString()).apply()
    }

    private fun tokenKey(c: Computer) = "token-" + c.server

    // ---- pairing -------------------------------------------------------------------------------------------------

    /** Starts pairing with a scanned link: connects and shows the six digits, then waits for the computer. */
    suspend fun pair(link: String) {
        val core = core ?: return
        val info = try {
            readPairLink(link)
        } catch (e: Exception) {
            phase = Phase.Failed("This is not an inalterm pairing code.")
            return
        }
        if (info.expires.toLong() * 1000 < System.currentTimeMillis()) {
            phase = Phase.Failed("This pairing code has expired. Show a new one on the computer.")
            return
        }
        val computer = Computer(info.name, info.server)
        current = computer
        phase = Phase.Connecting
        dropConnection()
        try {
            val conn = core.connect(info.server)
            connection = conn
            val code = conn.pair(info.link)
            phase = Phase.Pairing(code)
            if (!conn.pairResult()) {
                phase = Phase.Failed("The computer did not accept this phone.")
                dropConnection()
                return
            }
            computers = computers.filter { it.server != computer.server } + computer
            save()
            secrets.set(tokenKey(computer), null)
            phase = Phase.NeedsPin(null)
        } catch (e: Exception) {
            phase = Phase.Failed(describe(e))
            dropConnection()
        }
    }

    // ---- signing in ----------------------------------------------------------------------------------------------

    /** Connects to a paired computer and signs in with its remembered token, or asks for the PIN. */
    suspend fun open(computer: Computer) {
        val core = core ?: return
        current = computer
        terminals = emptyList()
        phase = Phase.Connecting
        dropConnection()
        try {
            val conn = core.connect(computer.server)
            connection = conn
            secrets.get(tokenKey(computer))?.let { token ->
                val r = conn.auth(null, token, false)
                if (r.ok) {
                    signedIn(conn)
                    return
                }
                secrets.set(tokenKey(computer), null)
            }
            phase = Phase.NeedsPin(null)
        } catch (e: Exception) {
            phase = Phase.Failed(describe(e))
            dropConnection()
        }
    }

    suspend fun signIn(pin: String, remember: Boolean) {
        val conn = connection ?: return
        val computer = current ?: return
        try {
            val r = conn.auth(pin, null, remember)
            if (r.ok) {
                r.token?.let { secrets.set(tokenKey(computer), it) }
                signedIn(conn)
            } else if (r.lockedSecs > 0u) {
                phase = Phase.NeedsPin("Too many tries. Wait ${r.lockedSecs} seconds.")
            } else {
                phase = Phase.NeedsPin("Wrong PIN.")
            }
        } catch (e: Exception) {
            phase = Phase.Failed(describe(e))
        }
    }

    private suspend fun signedIn(conn: Connection) {
        phase = Phase.Ready
        terminals = try { conn.terminals() } catch (e: Exception) { emptyList() }
        val l = object : TerminalsListener {
            override fun onTerminals(terminals: List<RemoteTerminal>) {
                this@AppModel.terminals = terminals
            }

            override fun onClosed() {
                if (connection === conn) connectionClosed()
            }
        }
        listener = l
        conn.watchTerminals(l)
    }

    private fun connectionClosed() {
        if (phase == Phase.Ready) phase = Phase.Failed("The connection to the computer ended.")
        connection = null
    }

    // ---- terminals -----------------------------------------------------------------------------------------------

    suspend fun newTab() {
        try { connection?.newTab() } catch (_: Exception) {}
    }

    suspend fun openTerminal(t: RemoteTerminal, cols: UShort, rows: UShort, listener: TerminalListener): Terminal {
        val conn = connection ?: throw IllegalStateException("Not connected")
        return conn.open(t.session, cols, rows, listener)
    }

    /** Coming back to the foreground: a connection that ended is made again. */
    suspend fun reconnectIfNeeded() {
        val c = current ?: return
        if (connection != null || phase == Phase.Connecting) return
        if (phase is Phase.Pairing) return
        open(c)
    }

    fun forget(c: Computer) {
        computers = computers.filter { it != c }
        secrets.set(tokenKey(c), null)
        save()
    }

    suspend fun leave() {
        current = null
        phase = Phase.Idle
        terminals = emptyList()
        dropConnection()
    }

    val isConnected get() = connection != null

    private suspend fun dropConnection() {
        val c = connection
        connection = null
        listener = null
        try { c?.disconnect() } catch (_: Exception) {}
    }

    companion object {
        fun describe(e: Throwable): String {
            val m = (e as? MobileException)?.message ?: e.message ?: e.toString()
            // the computer's close codes (inal-remote's client): 1 not paired, 2 refused
            if (m.contains("unknown device") || m.contains("(code 1)")) {
                return "This computer does not know this phone any more. Remove it here and pair again."
            }
            if (m.contains("cannot reach")) {
                return "The computer cannot be reached. Check that inalterm is running there and sharing is on."
            }
            return m
        }
    }
}
