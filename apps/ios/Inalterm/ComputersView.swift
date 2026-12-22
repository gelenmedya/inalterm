import SwiftUI

/// The first screen: the paired computers, and adding one by scanning the code it shows.
struct ComputersView: View {
    @Environment(AppModel.self) private var model
    @State private var adding = false
    @State private var path: [Computer] = []

    var body: some View {
        NavigationStack(path: $path) {
            Group {
                if let err = model.startError {
                    ContentUnavailableView("inalterm could not start", systemImage: "exclamationmark.triangle", description: Text(err))
                } else if model.computers.isEmpty {
                    ContentUnavailableView {
                        Label("No computers yet", systemImage: "desktopcomputer")
                    } description: {
                        Text("On your computer, open inalterm's Settings › Remote and choose Pair a phone. Then scan the code it shows.")
                    } actions: {
                        Button("Add a computer") { adding = true }
                            .buttonStyle(.glassProminent)
                    }
                } else {
                    List {
                        ForEach(model.computers) { c in
                            NavigationLink(value: c) {
                                Label(c.name, systemImage: "desktopcomputer")
                                    .font(.body.weight(.medium))
                                    .padding(.vertical, 6)
                            }
                        }
                        .onDelete { idx in idx.map { model.computers[$0] }.forEach(model.forget) }
                    }
                }
            }
            .navigationTitle("Computers")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button { adding = true } label: { Image(systemName: "plus") }
                        .accessibilityLabel("Add a computer")
                }
            }
            .task {
                // a hook for simulator runs: open the only computer at once
                #if DEBUG
                if TestHooks.env["INAL_PIN"] != nil, TestHooks.env["INAL_PAIR_LINK"] == nil, let c = model.computers.first { path = [c] }
                #endif
            }
            .navigationDestination(for: Computer.self) { c in
                ComputerView(computer: c)
            }
            .sheet(isPresented: $adding) {
                AddComputerView { link in
                    adding = false
                    startPairing(link)
                }
            }
            .onChange(of: path) { _, p in
                // back on the list: the computer's connection ends (it is made again when one is opened)
                if p.isEmpty { Task { await model.leave() } }
            }
            .onChange(of: model.pendingLink) { _, link in
                guard let link else { return }
                model.pendingLink = nil
                adding = false
                startPairing(link)
            }
        }
    }

    private func startPairing(_ link: String) {
        guard let info = try? readPairLink(link: link) else {
            model.phase = .failed("This is not an inalterm pairing code.")
            return
        }
        let c = Computer(name: info.name, server: info.server)
        // marked before the screen opens, so the computer's screen does not start a connection of its own
        model.current = c
        model.phase = .connecting
        path = [c]
        Task { await model.pair(link: link) }
    }
}

/// One computer: connecting, pairing, the PIN, then its terminals.
struct ComputerView: View {
    @Environment(AppModel.self) private var model
    let computer: Computer

    var body: some View {
        Group {
            switch model.current == computer ? model.phase : .idle {
            case .idle, .connecting:
                ProgressView("Connecting to \(computer.name)…")
            case let .pairing(code):
                PairingCodeView(code: code, name: computer.name)
            case let .needsPin(message):
                PinView(name: computer.name, message: message)
            case .ready:
                TerminalsView()
            case let .failed(message):
                ContentUnavailableView {
                    Label("Cannot connect", systemImage: "wifi.exclamationmark")
                } description: {
                    Text(message)
                } actions: {
                    Button("Try again") { Task { await model.open(computer) } }
                        .buttonStyle(.glassProminent)
                }
            }
        }
        .navigationTitle(computer.name)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            // opened from the list; a pairing that just began has its own connection
            if model.current == computer, model.isConnected || model.phase == .connecting { return }
            await model.open(computer)
        }
    }
}

/// The six digits to compare with the computer's.
struct PairingCodeView: View {
    let code: String
    let name: String

    var body: some View {
        VStack(spacing: 28) {
            Image(systemName: "lock.shield")
                .font(.system(size: 44))
                .foregroundStyle(.tint)
            Text("Check that \(name) shows the same code")
                .font(.title3.weight(.semibold))
                .multilineTextAlignment(.center)
            Text(spaced(code))
                .font(.system(size: 44, weight: .semibold, design: .monospaced))
                .padding(.horizontal, 28)
                .padding(.vertical, 18)
                .glassEffect(.regular, in: .rect(cornerRadius: 22))
            Text("Then accept this phone on the computer.")
                .foregroundStyle(.secondary)
            ProgressView()
        }
        .padding(32)
    }

    private func spaced(_ s: String) -> String {
        s.count == 6 ? "\(s.prefix(3)) \(s.suffix(3))" : s
    }
}

/// The computer's PIN, and whether to remember it.
struct PinView: View {
    @Environment(AppModel.self) private var model
    let name: String
    let message: String?
    @State private var pin = ""
    @State private var remember = true
    @State private var busy = false
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 22) {
            Image(systemName: "key")
                .font(.system(size: 40))
                .foregroundStyle(.tint)
            Text("PIN of \(name)")
                .font(.title3.weight(.semibold))
            SecureField("PIN", text: $pin)
                .keyboardType(.numberPad)
                .textContentType(.oneTimeCode)
                .font(.title2.monospaced())
                .multilineTextAlignment(.center)
                .padding(14)
                .glassEffect(.regular, in: .rect(cornerRadius: 16))
                .focused($focused)
                .frame(maxWidth: 260)
            if let message {
                Text(message).foregroundStyle(.red)
            }
            Toggle("Remember on this phone", isOn: $remember)
                .frame(maxWidth: 300)
            Button {
                busy = true
                Task {
                    await model.signIn(pin: pin, remember: remember)
                    busy = false
                    pin = ""
                }
            } label: {
                Text("Sign in").frame(maxWidth: 220)
            }
            .buttonStyle(.glassProminent)
            .controlSize(.large)
            .disabled(pin.count < 4 || busy)
        }
        .padding(32)
        .onAppear { focused = true }
    }
}
