import SwiftUI

/// The computer's terminals, grouped by window and tab, with inalterm's status marks.
struct TerminalsView: View {
    @Environment(AppModel.self) private var model

    private var windows: [(UInt64, [(UInt64, [RemoteTerminal])])] {
        let byWindow = Dictionary(grouping: model.terminals, by: \.window)
        return byWindow.keys.sorted().map { w in
            let tabs = Dictionary(grouping: byWindow[w]!, by: \.tab)
            return (w, tabs.keys.sorted().map { t in (t, tabs[t]!.sorted { $0.pane < $1.pane }) })
        }
    }

    @State private var opened: RemoteTerminal?

    var body: some View {
        List {
            if model.terminals.isEmpty {
                Text("No terminals are open on the computer.")
                    .foregroundStyle(.secondary)
            }
            ForEach(windows, id: \.0) { window, tabs in
                Section(windows.count > 1 ? "Window \(window)" : "Terminals") {
                    ForEach(tabs, id: \.0) { _, panes in
                        ForEach(panes, id: \.session) { t in
                            NavigationLink {
                                TerminalScreen(info: t)
                            } label: {
                                TerminalRow(t: t, split: panes.count > 1)
                            }
                        }
                    }
                }
            }
        }
        .navigationDestination(item: $opened) { t in TerminalScreen(info: t) }
        .onChange(of: model.terminals.count, initial: true) { _, n in
            #if DEBUG
            if TestHooks.env["INAL_OPEN"] == "1", n > 0, opened == nil { opened = model.terminals.first }
            #endif
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { Task { await model.newTab() } } label: { Image(systemName: "plus") }
                    .accessibilityLabel("New tab")
            }
        }
    }
}

struct TerminalRow: View {
    let t: RemoteTerminal
    let split: Bool

    var body: some View {
        HStack(spacing: 12) {
            StatusMark(status: t.status)
            VStack(alignment: .leading, spacing: 3) {
                Text(t.tabName ?? (t.title.isEmpty ? t.shell : t.title))
                    .font(.body.weight(.medium))
                    .lineLimit(1)
                HStack(spacing: 6) {
                    Text(t.shell)
                    if split { Text("· pane \(t.pane)") }
                    Text("· \(t.cols)×\(t.rows)")
                }
                .font(.caption)
                .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 4)
    }
}

/// inalterm's marks: working (a spinner), waiting for you, done, error.
struct StatusMark: View {
    let status: String

    var body: some View {
        switch status {
        case "working":
            ProgressView().controlSize(.small).frame(width: 22)
        case "waiting":
            Image(systemName: "hand.raised.fill").foregroundStyle(.orange).frame(width: 22)
        case "done":
            Image(systemName: "checkmark.circle.fill").foregroundStyle(.green).frame(width: 22)
        case "error":
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.red).frame(width: 22)
        default:
            Image(systemName: "terminal").foregroundStyle(.secondary).frame(width: 22)
        }
    }
}
