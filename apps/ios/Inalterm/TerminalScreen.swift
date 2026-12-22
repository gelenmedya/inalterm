import CoreText
import QuartzCore
import SwiftUI
import UIKit

/// One terminal of the computer, full screen: the grid drawn by the core into a Metal layer, the system keyboard and a
/// row of keys the keyboard lacks.
struct TerminalScreen: View {
    @Environment(AppModel.self) private var model
    let info: RemoteTerminal
    @State private var session = TerminalSession()

    var body: some View {
        VStack(spacing: 0) {
            TerminalSurface(session: session)
                .ignoresSafeArea(.container, edges: .horizontal)
            KeyRow(session: session)
        }
        .background(Color(red: 0.118, green: 0.118, blue: 0.125))
        .navigationTitle(session.title.isEmpty ? (info.tabName ?? info.title) : session.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.hidden, for: .navigationBar)
        .overlay {
            if let message = session.ended {
                VStack(spacing: 12) {
                    Text(message).font(.headline)
                    Button("Open again") { Task { await session.open(info, model: model) } }
                        .buttonStyle(.glassProminent)
                }
                .padding(24)
                .glassEffect(.regular, in: .rect(cornerRadius: 24))
            }
        }
        .task { await session.open(info, model: model) }
        .onDisappear { session.close() }
    }
}

/// The open terminal and what the screen needs of it; the core calls the listener on its own threads.
@MainActor @Observable
final class TerminalSession {
    var title = ""
    var ended: String?
    /// Sticky modifiers from the key row: they apply to the next key or letter, then let go.
    var ctrl = false
    var alt = false

    @ObservationIgnored var terminal: Terminal?
    @ObservationIgnored weak var view: TerminalMetalView?
    @ObservationIgnored private var info: RemoteTerminal?

    func open(_ info: RemoteTerminal, model: AppModel) async {
        self.info = info
        ended = nil
        // the size the view fits now (or the computer's until the view is laid out)
        let size = view?.gridSize() ?? GridSize(cols: info.cols, rows: info.rows)
        do {
            let t = try await model.openTerminal(info, cols: size.cols, rows: size.rows, listener: Ear(session: self))
            terminal = t
            view?.show(t)
            #if DEBUG
            if let typed = TestHooks.env["INAL_TYPE"] {
                try? await Task.sleep(for: .seconds(2))
                type(typed.replacingOccurrences(of: "\\n", with: "\n"))
            }
            #endif
        } catch {
            ended = AppModel.describe(error)
        }
    }

    func close() {
        terminal?.close()
        terminal = nil
        view?.show(nil)
    }

    fileprivate func exited(_ code: UInt32?) {
        ended = code.map { "The shell ended (exit code \($0))." } ?? "The terminal closed."
        view?.show(nil)
        terminal = nil
    }

    /// A key from the key row or a hardware keyboard, with the sticky modifiers applied.
    func key(_ name: String, shift: Bool = false, text: String? = nil) {
        terminal?.key(key: name, ctrl: ctrl, alt: alt, shift: shift, text: text)
        ctrl = false
        alt = false
    }

    /// Committed text from the keyboard. With Ctrl or Alt held from the key row, its first letter becomes a chord.
    func type(_ text: String) {
        guard let t = terminal, !text.isEmpty else { return }
        if ctrl || alt, let first = text.first {
            let s = String(first).lowercased()
            t.key(key: s, ctrl: ctrl, alt: alt, shift: false, text: String(first))
            ctrl = false
            alt = false
            let rest = String(text.dropFirst())
            if !rest.isEmpty { t.text(text: rest) }
            return
        }
        t.text(text: text)
    }
}

private final class Ear: TerminalListener, @unchecked Sendable {
    weak var session: TerminalSession?
    init(session: TerminalSession) { self.session = session }
    func onUpdate() {}  // the display link asks the renderer every frame
    func onSize(cols: UInt16, rows: UInt16) {}
    func onTitle(title: String) { Task { @MainActor in self.session?.title = title } }
    func onExit(code: UInt32?) { Task { @MainActor in self.session?.exited(code) } }
}

// MARK: the surface

struct TerminalSurface: UIViewRepresentable {
    let session: TerminalSession

    func makeUIView(context: Context) -> TerminalMetalView {
        let v = TerminalMetalView(session: session)
        session.view = v
        if let t = session.terminal { v.show(t) }
        return v
    }

    func updateUIView(_ v: TerminalMetalView, context: Context) {}

    static func dismantleUIView(_ v: TerminalMetalView, coordinator: ()) {
        v.stop()
    }
}

/// The Metal layer the core draws into, the keyboard proxy, and the gestures.
final class TerminalMetalView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    private var metal: CAMetalLayer { layer as! CAMetalLayer }

    private weak var session: TerminalSession?
    private var renderer: Renderer?
    private var link: CADisplayLink?
    private let input = KeyboardProxy()
    private var pinchStart: Float = 13
    private var panRest: CGFloat = 0

    init(session: TerminalSession) {
        self.session = session
        super.init(frame: .zero)
        backgroundColor = UIColor(red: 0.118, green: 0.118, blue: 0.125, alpha: 1)
        metal.pixelFormat = .bgra8Unorm
        metal.framebufferOnly = true
        input.onText = { [weak self] in self?.session?.type($0) }
        input.onKey = { [weak self] name, ctrl, alt, shift in
            guard let s = self?.session, let t = s.terminal else { return }
            t.key(key: name, ctrl: ctrl || s.ctrl, alt: alt || s.alt, shift: shift, text: nil)
            s.ctrl = false
            s.alt = false
        }
        input.onPaste = { [weak self] in self?.session?.terminal?.paste(text: $0) }
        addSubview(input)
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:))))
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var fontPt: Float {
        get { UserDefaults.standard.object(forKey: "fontPt") as? Float ?? 12 }
        set { UserDefaults.standard.set(newValue, forKey: "fontPt") }
    }

    private func pixels() -> (UInt32, UInt32) {
        let scale = window?.screen.scale ?? UIScreen.main.scale
        return (UInt32(max(bounds.width * scale, 1)), UInt32(max(bounds.height * scale, 1)))
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil else { return }
        if renderer == nil {
            let scale = window!.screen.scale
            contentScaleFactor = scale
            metal.contentsScale = scale
            let (w, h) = pixels()
            metal.drawableSize = CGSize(width: Int(w), height: Int(h))
            let ptr = UInt64(UInt(bitPattern: Unmanaged.passUnretained(metal).toOpaque()))
            renderer = try? Renderer(layer: ptr, width: w, height: h, scale: Float(scale), fontPt: fontPt, emoji: CoreTextEmoji())
            if let t = session?.terminal { _ = renderer?.attach(terminal: t) }
        }
        if link == nil {
            let l = CADisplayLink(target: self, selector: #selector(tick))
            l.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 120, preferred: 60)
            l.add(to: .main, forMode: .common)
            link = l
        }
        input.becomeFirstResponder()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let (w, h) = pixels()
        metal.drawableSize = CGSize(width: Int(w), height: Int(h))
        _ = renderer?.resize(width: w, height: h)
    }

    /// The grid that fits now, before a terminal is attached.
    func gridSize() -> GridSize? {
        guard let r = renderer else { return nil }
        let (w, h) = pixels()
        return r.resize(width: w, height: h)
    }

    func show(_ t: Terminal?) {
        _ = renderer?.attach(terminal: t)
        if t != nil { input.becomeFirstResponder() }
    }

    func stop() {
        link?.invalidate()
        link = nil
        _ = renderer?.attach(terminal: nil)
        input.resignFirstResponder()
    }

    @objc private func tick() {
        _ = renderer?.render()
    }

    @objc private func tapped() {
        if input.isFirstResponder { input.resignFirstResponder() } else { input.becomeFirstResponder() }
    }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard let r = renderer else { return }
        switch g.state {
        case .began: pinchStart = r.fontSize()
        case .changed:
            _ = r.setFont(pt: (pinchStart * Float(g.scale) * 2).rounded() / 2)
        case .ended: fontPt = r.fontSize()
        default: break
        }
    }

    @objc private func panned(_ g: UIPanGestureRecognizer) {
        guard let r = renderer, let t = session?.terminal else { return }
        if g.state == .began { panRest = 0 }
        let dy = g.translation(in: self).y + panRest
        g.setTranslation(.zero, in: self)
        let cell = CGFloat(r.cellHeight())
        let lines = Int32((dy / cell).rounded(.towardZero))
        panRest = dy - CGFloat(lines) * cell
        // dragging down shows what came before
        if lines != 0 { t.scroll(lines: lines) }
    }
}

// MARK: the keyboard

/// An invisible text view that takes the system keyboard. Letters reach the terminal when they are committed, so
/// Turkish letters, dictation and CJK composition (marked text) work as the keyboard means them; a backspace is
/// caught on a one-space buffer so it works when there is nothing typed.
final class KeyboardProxy: UITextView, UITextViewDelegate {
    var onText: (String) -> Void = { _ in }
    var onKey: (String, Bool, Bool, Bool) -> Void = { _, _, _, _ in }
    var onPaste: (String) -> Void = { _ in }
    private static let rest = " "

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: 1, height: 1), textContainer: nil)
        delegate = self
        alpha = 0.011
        text = Self.rest
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        keyboardAppearance = .dark
        inlinePredictionType = .no
        returnKeyType = .default
        inputAssistantItem.leadingBarButtonGroups = []
        inputAssistantItem.trailingBarButtonGroups = []
    }

    required init?(coder: NSCoder) { fatalError() }

    func textView(_ tv: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        // while composing, the keyboard edits its marked text itself
        if tv.markedTextRange != nil { return true }
        if text.isEmpty {
            // backspace (on the buffer's space, or a selection the keyboard made)
            for _ in 0..<max(range.length, 1) { onKey("backspace", false, false, false) }
            reset()
            return false
        }
        if text == "\n" {
            onKey("enter", false, false, false)
            return false
        }
        // a composing keyboard (Chinese, Japanese, Korean) builds marked text in the buffer; it is sent when committed
        if Self.composes(tv.textInputMode) { return true }
        onText(text)
        return false
    }

    func textViewDidChange(_ tv: UITextView) {
        // a composition (or dictation) was committed into the buffer: send what came after the resting space
        guard tv.markedTextRange == nil else { return }
        let t = tv.text ?? ""
        if t != Self.rest {
            let committed = t.hasPrefix(Self.rest) ? String(t.dropFirst(Self.rest.count)) : t
            if !committed.isEmpty { onText(committed) }
            reset()
        }
    }

    private static func composes(_ mode: UITextInputMode?) -> Bool {
        guard let lang = mode?.primaryLanguage else { return false }
        return ["zh", "ja", "ko", "yue"].contains { lang.hasPrefix($0) }
    }

    private func reset() {
        DispatchQueue.main.async {
            if self.markedTextRange == nil, self.text != Self.rest {
                self.text = Self.rest
            }
            self.selectedRange = NSRange(location: (Self.rest as NSString).length, length: 0)
        }
    }

    override func paste(_ sender: Any?) {
        if let s = UIPasteboard.general.string { onPaste(s) }
    }

    // a hardware keyboard's keys that type no text
    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = Set<UIPress>()
        for p in presses {
            guard let k = p.key, let name = Self.name(for: k) else { rest.insert(p); continue }
            onKey(name, k.modifierFlags.contains(.control), k.modifierFlags.contains(.alternate), k.modifierFlags.contains(.shift))
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }

    private static func name(for k: UIKey) -> String? {
        let ctrl = k.modifierFlags.contains(.control)
        switch k.keyCode {
        case .keyboardEscape: return "escape"
        case .keyboardTab: return "tab"
        case .keyboardUpArrow: return "up"
        case .keyboardDownArrow: return "down"
        case .keyboardLeftArrow: return "left"
        case .keyboardRightArrow: return "right"
        case .keyboardHome: return "home"
        case .keyboardEnd: return "end"
        case .keyboardPageUp: return "pageup"
        case .keyboardPageDown: return "pagedown"
        case .keyboardDeleteForward: return "delete"
        case .keyboardF1: return "f1"
        case .keyboardF2: return "f2"
        case .keyboardF3: return "f3"
        case .keyboardF4: return "f4"
        case .keyboardF5: return "f5"
        case .keyboardF6: return "f6"
        case .keyboardF7: return "f7"
        case .keyboardF8: return "f8"
        case .keyboardF9: return "f9"
        case .keyboardF10: return "f10"
        case .keyboardF11: return "f11"
        case .keyboardF12: return "f12"
        default:
            // Ctrl+letter from a hardware keyboard
            if ctrl, let c = k.charactersIgnoringModifiers.lowercased().first, c.isLetter || "[]\\@^_ ".contains(c) {
                return String(c)
            }
            return nil
        }
    }
}

// MARK: the key row

/// Keys a phone keyboard lacks, on Liquid Glass above it. Ctrl and Alt are sticky: they hold for the next key.
struct KeyRow: View {
    @Bindable var session: TerminalSession

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            GlassEffectContainer(spacing: 6) {
                HStack(spacing: 6) {
                    key("esc") { session.key("escape") }
                    key("tab") { session.key("tab") }
                    key("⇧tab") { session.key("tab", shift: true) }
                    toggle("ctrl", on: $session.ctrl)
                    toggle("alt", on: $session.alt)
                    key(symbol: "arrow.left") { session.key("left") }
                    key(symbol: "arrow.up") { session.key("up") }
                    key(symbol: "arrow.down") { session.key("down") }
                    key(symbol: "arrow.right") { session.key("right") }
                    key("/") { session.type("/") }
                    key("|") { session.type("|") }
                    key("~") { session.type("~") }
                    key("-") { session.type("-") }
                }
                .padding(.horizontal, 10)
            }
        }
        .padding(.vertical, 6)
    }

    private func key(_ title: String = "", symbol: String? = nil, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Group {
                if let symbol { Image(systemName: symbol) } else { Text(title) }
            }
            .font(.system(size: 15, weight: .medium, design: .monospaced))
            .frame(minWidth: 30, minHeight: 30)
        }
        .buttonStyle(.glass)
    }

    private func toggle(_ title: String, on: Binding<Bool>) -> some View {
        Button { on.wrappedValue.toggle() } label: {
            Text(title)
                .font(.system(size: 15, weight: .medium, design: .monospaced))
                .frame(minWidth: 30, minHeight: 30)
        }
        .buttonStyle(on.wrappedValue ? AnyPrimitiveButtonStyle(.glassProminent) : AnyPrimitiveButtonStyle(.glass))
    }
}

/// Picks one of two button styles at run time.
struct AnyPrimitiveButtonStyle: PrimitiveButtonStyle {
    private let make: (Configuration) -> AnyView
    init<S: PrimitiveButtonStyle>(_ s: S) { make = { AnyView(s.makeBody(configuration: $0)) } }
    func makeBody(configuration: Configuration) -> some View { make(configuration) }
}

// MARK: emoji

/// Draws colour emoji with Apple Color Emoji through CoreText, for the core's glyph atlas.
final class CoreTextEmoji: EmojiDrawer, @unchecked Sendable {
    func draw(text: String, px: Float, width: UInt32, height: UInt32, baseline: Float) -> Data {
        let (w, h) = (Int(width), Int(height))
        var data = Data(count: w * h * 4)
        data.withUnsafeMutableBytes { buf in
            guard let ctx = CGContext(
                data: buf.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) else { return }
            let font = CTFontCreateWithName("AppleColorEmoji" as CFString, CGFloat(px) * 0.92, nil)
            let attr = NSAttributedString(string: text, attributes: [.font: font])
            let line = CTLineCreateWithAttributedString(attr)
            let bounds = CTLineGetBoundsWithOptions(line, .useGlyphPathBounds)
            ctx.textPosition = CGPoint(x: (CGFloat(w) - bounds.width) / 2 - bounds.minX, y: CGFloat(h) - CGFloat(baseline))
            CTLineDraw(line, ctx)
        }
        return data
    }
}
