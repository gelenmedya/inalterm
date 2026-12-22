import Foundation
import Observation
import UIKit

/// A computer this phone is paired with (kept in UserDefaults; its token is in the Keychain).
struct Computer: Codable, Identifiable, Hashable {
    var id: String { server }
    var name: String
    /// Where it is (from the pairing link), for `Core.connect`.
    var server: String
}

/// Where a computer's connection stands, for the screens.
enum Phase: Equatable {
    case idle
    case connecting
    /// Pairing: the six digits to compare with the computer's.
    case pairing(code: String)
    /// The PIN is needed (again); `message` says why when it was wrong or locked.
    case needsPin(message: String?)
    case ready
    case failed(String)
}

/// The app's state: the core, the paired computers and the one connection in use.
@MainActor @Observable
final class AppModel {
    static let shared = AppModel()

    let core: Core?
    let startError: String?
    var computers: [Computer] = []
    /// The computer being shown, and its connection's phase.
    var current: Computer?
    var phase: Phase = .idle
    var terminals: [RemoteTerminal] = []
    /// A pairing link opened from outside (the camera, a URL); the computers screen picks it up.
    var pendingLink: String?

    @ObservationIgnored private var connection: Connection?
    @ObservationIgnored private var listener: ListListener?

    private init() {
        do {
            core = try Core(key: Keychain.deviceKey(), deviceName: UIDevice.current.name)
            startError = nil
        } catch {
            core = nil
            startError = "\(error)"
        }
        if let data = UserDefaults.standard.data(forKey: "computers"),
           let list = try? JSONDecoder().decode([Computer].self, from: data) {
            computers = list
        }
    }

    private func save() {
        UserDefaults.standard.set(try? JSONEncoder().encode(computers), forKey: "computers")
    }

    private func tokenKey(_ c: Computer) -> String { "token-" + c.server }

    // MARK: pairing

    /// Starts pairing with a scanned link: connects and shows the six digits, then waits for the computer.
    func pair(link: String) async {
        guard let core else { return }
        let info: PairLinkInfo
        do { info = try readPairLink(link: link) } catch { phase = .failed("This is not an inalterm pairing code."); return }
        if Date(timeIntervalSince1970: TimeInterval(info.expires)) < Date() {
            phase = .failed("This pairing code has expired. Show a new one on the computer.")
            return
        }
        let computer = Computer(name: info.name, server: info.server)
        current = computer
        phase = .connecting
        await dropConnection()
        do {
            let conn = try await core.connect(server: info.server)
            connection = conn
            let code = try await conn.pair(link: info.link)
            phase = .pairing(code: code)
            guard try await conn.pairResult() else {
                phase = .failed("The computer did not accept this phone.")
                await dropConnection()
                return
            }
            computers.removeAll { $0.server == computer.server }
            computers.append(computer)
            save()
            Keychain.set(tokenKey(computer), nil)
            phase = .needsPin(message: nil)
        } catch {
            phase = .failed(Self.describe(error))
            await dropConnection()
        }
    }

    // MARK: signing in

    /// Connects to a paired computer and signs in with its remembered token, or asks for the PIN.
    func open(_ computer: Computer) async {
        guard let core else { return }
        current = computer
        terminals = []
        phase = .connecting
        await dropConnection()
        do {
            let conn = try await core.connect(server: computer.server)
            connection = conn
            if let token = Keychain.get(tokenKey(computer)) {
                let r = try await conn.auth(pin: nil, token: token, remember: false)
                if r.ok { await signedIn(conn); return }
                Keychain.set(tokenKey(computer), nil)
            }
            phase = .needsPin(message: nil)
        } catch {
            phase = .failed(Self.describe(error))
            await dropConnection()
        }
    }

    func signIn(pin: String, remember: Bool) async {
        guard let conn = connection, let computer = current else { return }
        do {
            let r = try await conn.auth(pin: pin, token: nil, remember: remember)
            if r.ok {
                if let token = r.token { Keychain.set(tokenKey(computer), token) }
                await signedIn(conn)
            } else if r.lockedSecs > 0 {
                phase = .needsPin(message: "Too many tries. Wait \(r.lockedSecs) seconds.")
            } else {
                phase = .needsPin(message: "Wrong PIN.")
            }
        } catch {
            phase = .failed(Self.describe(error))
        }
    }

    private func signedIn(_ conn: Connection) async {
        phase = .ready
        terminals = (try? await conn.terminals()) ?? []
        let l = ListListener(model: self)
        listener = l
        conn.watchTerminals(listener: l)
    }

    fileprivate func listChanged(_ list: [RemoteTerminal]) { terminals = list }

    fileprivate func connectionClosed() {
        if phase == .ready { phase = .failed("The connection to the computer ended.") }
        connection = nil
    }

    // MARK: terminals

    func newTab() async {
        try? await connection?.newTab()
    }

    func openTerminal(_ t: RemoteTerminal, cols: UInt16, rows: UInt16, listener: TerminalListener) async throws -> Terminal {
        guard let conn = connection else { throw NSError(domain: "inalterm", code: 1, userInfo: [NSLocalizedDescriptionKey: "Not connected"]) }
        return try await conn.open(session: t.session, cols: cols, rows: rows, listener: listener)
    }

    /// Coming back to the foreground: a connection that ended is made again.
    func reconnectIfNeeded() async {
        guard let c = current, connection == nil, phase != .connecting else { return }
        if case .pairing = phase { return }
        await open(c)
    }

    func forget(_ c: Computer) {
        computers.removeAll { $0 == c }
        Keychain.set(tokenKey(c), nil)
        save()
    }

    func leave() async {
        current = nil
        phase = .idle
        terminals = []
        await dropConnection()
    }

    var isConnected: Bool { connection != nil }

    private func dropConnection() async {
        let c = connection
        connection = nil
        listener = nil
        await c?.close()
    }

    static func describe(_ error: Error) -> String {
        guard let e = error as? MobileError, case let .Failed(m) = e else { return error.localizedDescription }
        // the computer's close codes (inal-remote's client): 1 not paired, 2 refused
        if m.contains("unknown device") || m.contains("(code 1)") {
            return "This computer does not know this phone any more. Remove it here and pair again."
        }
        if m.contains("cannot reach") {
            return "The computer cannot be reached. Check that inalterm is running there and sharing is on."
        }
        return m
    }
}

/// Hands the core's list updates to the model on the main thread.
final class ListListener: TerminalsListener, @unchecked Sendable {
    weak var model: AppModel?
    init(model: AppModel) { self.model = model }

    func onTerminals(terminals: [RemoteTerminal]) {
        Task { @MainActor in self.model?.listChanged(terminals) }
    }

    func onClosed() {
        Task { @MainActor in self.model?.connectionClosed() }
    }
}
