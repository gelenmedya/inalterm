package com.inalterm.remote

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.background
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.inal_mobile.RemoteTerminal
import uniffi.inal_mobile.readPairLink

/** The screens: the computers, one computer (connecting, pairing, PIN, its terminals), a terminal, the scanner. */
@Composable
fun Root(model: AppModel) {
    val scope = rememberCoroutineScope()
    var adding by remember { mutableStateOf(false) }
    var opened by remember { mutableStateOf<RemoteTerminal?>(null) }

    fun startPairing(link: String) {
        val info = try { readPairLink(link) } catch (e: Exception) {
            model.phase = Phase.Failed("This is not an inalterm pairing code.")
            return
        }
        // marked before the screen shows, so the computer's screen does not start a connection of its own
        model.current = Computer(info.name, info.server)
        model.phase = Phase.Connecting
        adding = false
        scope.launch { model.pair(link) }
    }

    LaunchedEffect(model.pendingLink) {
        val link = model.pendingLink ?: return@LaunchedEffect
        model.pendingLink = null
        startPairing(link)
    }

    GlassBackdrop {
        val computer = model.current
        when {
            opened != null -> {
                BackHandler { opened = null }
                TerminalScreen(model, opened!!, onBack = { opened = null })
            }
            adding -> {
                BackHandler { adding = false }
                AddComputerScreen(onBack = { adding = false }, onLink = ::startPairing)
            }
            computer != null -> {
                BackHandler { scope.launch { model.leave() } }
                ComputerScreen(model, computer, onOpen = { opened = it }, onBack = { scope.launch { model.leave() } })
            }
            else -> ComputersScreen(model, onAdd = { adding = true })
        }
    }
}

// ---- pieces ----------------------------------------------------------------------------------------------------

@Composable
fun GlassBar(title: String, onBack: (() -> Unit)? = null, actions: @Composable () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().statusBarsPadding().padding(horizontal = 12.dp, vertical = 8.dp).glass(RoundedCornerShape(26.dp)).padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (onBack != null) {
            IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
        } else {
            Spacer(Modifier.width(14.dp))
        }
        Text(title, style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f), maxLines = 1)
        actions()
    }
}

@Composable
fun GlassButton(text: String, enabled: Boolean = true, onClick: () -> Unit) {
    Button(
        onClick = onClick,
        enabled = enabled,
        colors = ButtonDefaults.buttonColors(containerColor = Accent.copy(alpha = 0.85f), contentColor = Color(0xFF00243D)),
        shape = RoundedCornerShape(18.dp),
    ) { Text(text, fontWeight = FontWeight.SemiBold) }
}

@Composable
fun Centered(content: @Composable () -> Unit) {
    Box(Modifier.fillMaxSize().systemBarsPadding().padding(28.dp), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(18.dp)) { content() }
    }
}

// ---- computers -------------------------------------------------------------------------------------------------

@Composable
fun ComputersScreen(model: AppModel, onAdd: () -> Unit) {
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize()) {
        GlassBar("Computers", actions = {
            IconButton(onClick = onAdd) { Icon(Icons.Default.Add, "Add a computer") }
        })
        when {
            model.startError != null -> Centered {
                Text("inalterm could not start", style = MaterialTheme.typography.titleLarge)
                Text(model.startError, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
            }
            model.computers.isEmpty() -> Centered {
                Text("No computers yet", style = MaterialTheme.typography.titleLarge)
                Text(
                    "On your computer, open inalterm's Settings › Remote and choose Pair a phone. Then scan the code it shows.",
                    textAlign = TextAlign.Center,
                    color = Color.White.copy(alpha = 0.7f),
                )
                GlassButton("Add a computer", onClick = onAdd)
            }
            else -> LazyColumn(Modifier.fillMaxSize(), contentPadding = androidx.compose.foundation.layout.PaddingValues(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                items(model.computers, key = { it.server }) { c ->
                    Row(
                        Modifier.fillMaxWidth().glass().clickable { scope.launch { model.open(c) } }.padding(start = 20.dp, top = 6.dp, bottom = 6.dp, end = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(c.name, fontSize = 18.sp, fontWeight = FontWeight.Medium, modifier = Modifier.weight(1f).padding(vertical = 12.dp), maxLines = 1)
                        IconButton(onClick = { model.forget(c) }) { Icon(Icons.Default.Delete, "Remove ${c.name}", tint = Color.White.copy(alpha = 0.6f)) }
                    }
                }
            }
        }
    }
}

/** One computer: connecting, pairing, the PIN, then its terminals. */
@Composable
fun ComputerScreen(model: AppModel, computer: Computer, onOpen: (RemoteTerminal) -> Unit, onBack: () -> Unit) {
    val scope = rememberCoroutineScope()
    // opened from the list a connection starts at once; a pairing that just began has its own
    LaunchedEffect(computer) {
        if (model.isConnected || model.phase == Phase.Connecting) return@LaunchedEffect
        model.open(computer)
    }
    Column(Modifier.fillMaxSize()) {
        GlassBar(computer.name, onBack = onBack, actions = {
            if (model.phase == Phase.Ready) IconButton(onClick = { scope.launch { model.newTab() } }) { Icon(Icons.Default.Add, "New tab") }
        })
        when (val p = model.phase) {
            Phase.Idle, Phase.Connecting -> Centered {
                CircularProgressIndicator()
                Text("Connecting to ${computer.name}…", color = Color.White.copy(alpha = 0.75f))
            }
            is Phase.Pairing -> PairingCode(p.code, computer.name)
            is Phase.NeedsPin -> PinScreen(model, computer.name, p.message)
            Phase.Ready -> TerminalList(model, onOpen)
            is Phase.Failed -> Centered {
                Text("Cannot connect", style = MaterialTheme.typography.titleLarge)
                Text(p.message, textAlign = TextAlign.Center, color = Color.White.copy(alpha = 0.75f))
                GlassButton("Try again") { scope.launch { model.open(computer) } }
            }
        }
    }
}

/** The six digits to compare with the computer's. */
@Composable
fun PairingCode(code: String, name: String) = Centered {
    Text("Check that $name shows the same code", style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
    val spaced = if (code.length == 6) code.take(3) + " " + code.takeLast(3) else code
    Text(
        spaced,
        fontSize = 44.sp,
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier.glass().padding(horizontal = 28.dp, vertical = 18.dp),
    )
    Text("Then accept this phone on the computer.", color = Color.White.copy(alpha = 0.7f))
    CircularProgressIndicator()
}

/** The computer's PIN, and whether to remember it. */
@Composable
fun PinScreen(model: AppModel, name: String, message: String?) {
    val scope = rememberCoroutineScope()
    var pin by remember { mutableStateOf("") }
    var remember by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }
    fun submit() {
        if (pin.length < 4 || busy) return
        busy = true
        scope.launch {
            model.signIn(pin, remember)
            busy = false
            pin = ""
        }
    }
    LaunchedEffect(Unit) { TestHooks.pin?.let { pin = it; submit() } }
    Centered {
        Text("PIN of $name", style = MaterialTheme.typography.titleLarge)
        OutlinedTextField(
            value = pin,
            onValueChange = { pin = it.filter(Char::isDigit).take(12) },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
            textStyle = MaterialTheme.typography.titleLarge.copy(fontFamily = FontFamily.Monospace, textAlign = TextAlign.Center),
            modifier = Modifier.width(240.dp).glass(RoundedCornerShape(16.dp)),
            placeholder = { Text("PIN", modifier = Modifier.fillMaxWidth(), textAlign = TextAlign.Center) },
        )
        if (message != null) Text(message, color = MaterialTheme.colorScheme.error)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Remember on this phone")
            Switch(checked = remember, onCheckedChange = { remember = it })
        }
        GlassButton("Sign in", enabled = pin.length >= 4 && !busy, onClick = ::submit)
    }
}

// ---- terminals -------------------------------------------------------------------------------------------------

/** The computer's terminals, grouped by window and tab, with inalterm's status marks. */
@Composable
fun TerminalList(model: AppModel, onOpen: (RemoteTerminal) -> Unit) {
    val byWindow = model.terminals.groupBy { it.window }
    LaunchedEffect(model.terminals.size) {
        if (TestHooks.openFirst && model.terminals.isNotEmpty()) {
            TestHooks.openFirst = false
            onOpen(model.terminals.first())
        }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = androidx.compose.foundation.layout.PaddingValues(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (model.terminals.isEmpty()) {
            item { Text("No terminals are open on the computer.", color = Color.White.copy(alpha = 0.7f), modifier = Modifier.padding(16.dp)) }
        }
        byWindow.keys.sorted().forEach { w ->
            item(key = "w$w") {
                Text(
                    if (byWindow.size > 1) "Window $w" else "Terminals",
                    style = MaterialTheme.typography.labelLarge,
                    color = Color.White.copy(alpha = 0.6f),
                    modifier = Modifier.padding(start = 8.dp, top = 6.dp),
                )
            }
            val tabs = byWindow.getValue(w).groupBy { it.tab }
            tabs.keys.sorted().forEach { tab ->
                val panes = tabs.getValue(tab).sortedBy { it.pane }
                items(panes, key = { it.session }) { t ->
                    Row(
                        Modifier.fillMaxWidth().glass().clickable { onOpen(t) }.padding(horizontal = 16.dp, vertical = 14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                    ) {
                        StatusMark(t.status)
                        Column(Modifier.weight(1f)) {
                            Text(t.tabName ?: t.title.ifEmpty { t.shell }, fontSize = 17.sp, fontWeight = FontWeight.Medium, maxLines = 1)
                            Text(
                                buildString {
                                    append(t.shell)
                                    if (panes.size > 1) append(" · pane ${t.pane}")
                                    append(" · ${t.cols}×${t.rows}")
                                },
                                fontSize = 12.sp,
                                color = Color.White.copy(alpha = 0.6f),
                            )
                        }
                    }
                }
            }
        }
    }
}

/** inalterm's marks: working (a spinner), waiting for you, done, error. */
@Composable
fun StatusMark(status: String) {
    Box(Modifier.size(24.dp), contentAlignment = Alignment.Center) {
        when (status) {
            "working" -> CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            "waiting" -> Box(Modifier.size(14.dp).background(Color(0xFFFFB04A), CircleShape))
            "done" -> Icon(Icons.Default.Check, "done", tint = Color(0xFF7BD88F))
            "error" -> Text("!", color = Color(0xFFFF7B86), fontWeight = FontWeight.Bold, fontSize = 18.sp)
            else -> Text(">_", color = Color.White.copy(alpha = 0.6f), fontFamily = FontFamily.Monospace, fontSize = 13.sp)
        }
    }
}

// ---- adding a computer -----------------------------------------------------------------------------------------

@Composable
fun AddComputerScreen(onBack: () -> Unit, onLink: (String) -> Unit) {
    var pasted by remember { mutableStateOf("") }
    val clipboard = LocalClipboardManager.current
    Column(Modifier.fillMaxSize()) {
        GlassBar("Add a computer", onBack = onBack)
        Column(Modifier.fillMaxSize().padding(20.dp), verticalArrangement = Arrangement.spacedBy(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            QrScanner(Modifier.fillMaxWidth().height(360.dp).glass(RoundedCornerShape(24.dp)), onLink)
            Text(
                "Point the camera at the code in inalterm's Settings › Remote.",
                textAlign = TextAlign.Center,
                color = Color.White.copy(alpha = 0.7f),
            )
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                OutlinedTextField(
                    value = pasted,
                    onValueChange = { pasted = it.trim() },
                    placeholder = { Text("inalterm://pair/…") },
                    singleLine = true,
                    modifier = Modifier.weight(1f).glass(RoundedCornerShape(16.dp)),
                )
                GlassButton("Pair", enabled = pasted.lowercase().startsWith("inalterm://pair/")) { onLink(pasted) }
            }
            TextButton(onClick = { clipboard.getText()?.text?.let { pasted = it.trim() } }) { Text("Paste") }
        }
    }
}
