import SwiftUI

@main
struct InaltermApp: App {
    @State private var model = AppModel.shared
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            ComputersView()
                .environment(model)
                .preferredColorScheme(.dark)
                // the camera app (or any link) opens inalterm://pair/…
                .onOpenURL { url in model.pendingLink = url.absoluteString }
                .task { await TestHooks.run(model) }
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active { Task { await model.reconnectIfNeeded() } }
                }
        }
    }
}

/// Simulator runs without anyone to tap (debug builds only): `SIMCTL_CHILD_INAL_PAIR_LINK` pairs with a link,
/// `SIMCTL_CHILD_INAL_PIN` signs in, `SIMCTL_CHILD_INAL_OPEN=1` opens the first terminal and `SIMCTL_CHILD_INAL_TYPE`
/// types into it.
enum TestHooks {
    static var env: [String: String] { ProcessInfo.processInfo.environment }

    @MainActor static func run(_ model: AppModel) async {
        #if DEBUG
        if let link = env["INAL_PAIR_LINK"] {
            model.pendingLink = link
        }
        guard let pin = env["INAL_PIN"] else { return }
        for _ in 0..<200 {
            if case .needsPin = model.phase { break }
            if model.phase == .ready { break }
            try? await Task.sleep(for: .milliseconds(100))
        }
        if case .needsPin = model.phase { await model.signIn(pin: pin, remember: true) }
        #endif
    }
}
