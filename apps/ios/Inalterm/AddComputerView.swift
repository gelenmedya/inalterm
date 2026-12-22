import SwiftUI
import VisionKit

/// Adding a computer: the camera reads the QR code inalterm shows; the link can also be pasted.
struct AddComputerView: View {
    let done: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var pasted = ""

    private var canScan: Bool {
        DataScannerViewController.isSupported && DataScannerViewController.isAvailable
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 20) {
                if canScan {
                    QRScanner { done($0) }
                        .clipShape(.rect(cornerRadius: 24))
                        .frame(maxHeight: 420)
                    Text("Point the camera at the code in inalterm's Settings › Remote.")
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                } else {
                    ContentUnavailableView("No camera", systemImage: "camera", description: Text("Paste the pairing link instead."))
                }
                HStack {
                    TextField("inalterm://pair/…", text: $pasted)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .padding(12)
                        .glassEffect(.regular, in: .rect(cornerRadius: 14))
                    Button("Pair") { done(pasted) }
                        .buttonStyle(.glassProminent)
                        .disabled(!pasted.lowercased().hasPrefix("inalterm://pair/"))
                }
                PasteButton(payloadType: String.self) { items in
                    if let s = items.first { pasted = s }
                }
                .labelStyle(.titleAndIcon)
            }
            .padding(20)
            .navigationTitle("Add a computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
    }
}

/// VisionKit's live QR reader; reports the first inalterm link it sees.
struct QRScanner: UIViewControllerRepresentable {
    let found: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let vc = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            isHighlightingEnabled: true
        )
        vc.delegate = context.coordinator
        try? vc.startScanning()
        return vc
    }

    func updateUIViewController(_ vc: DataScannerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(found: found) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        var done = false
        init(found: @escaping (String) -> Void) { self.found = found }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            for case let .barcode(code) in items {
                if !done, let s = code.payloadStringValue, s.lowercased().hasPrefix("inalterm://pair/") {
                    done = true
                    scanner.stopScanning()
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    found(s)
                }
            }
        }
    }
}
