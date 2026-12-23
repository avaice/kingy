import Carbon.HIToolbox
import Cocoa
import InputMethodKit

private let japaneseMode = "com.github.avaice.inputmethod.Kingy.Japanese"
private let romanMode = "com.github.avaice.inputmethod.Kingy.Roman"
private let contextLength = 256 // カーソルの手前から読む長さ（UTF-16）
private let atCursor = NSRange(location: NSNotFound, length: NSNotFound)

private func string(_ text: KingyText) -> String {
    String(decoding: UnsafeBufferPointer(start: text.bytes, count: text.len), as: UTF8.self)
}

// 入力先ごとに、InputMethodKit が一つずつ作る
@objc(InputController)
final class InputController: IMKInputController {
    private let session = kingy_ime_new()!
    private var roman = false
    private var marked = false // 入力先に未確定の文字列がある
    private var timer: Timer?

    deinit {
        kingy_ime_free(session)
    }

    // InputMethodKit は、どのメソッドもメインスレッドから呼ぶ

    override func activateServer(_ sender: Any!) {
        super.activateServer(sender)
        kingy_ime_reset(session)
        marked = false
    }

    override func deactivateServer(_ sender: Any!) {
        MainActor.assumeIsolated {
            commit()
            stop()
        }
        super.deactivateServer(sender)
    }

    override func hidePalettes() {
        MainActor.assumeIsolated { CandidateWindow.shared.hide() }
        super.hidePalettes()
    }

    override func setValue(_ value: Any!, forTag tag: Int, client sender: Any!) {
        if let mode = value as? String, mode == japaneseMode || mode == romanMode {
            MainActor.assumeIsolated { commit() }
            roman = mode == romanMode
        }
        super.setValue(value, forTag: tag, client: sender)
    }

    override func commitComposition(_ sender: Any!) {
        MainActor.assumeIsolated { commit() }
    }

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event, event.type == .keyDown else { return false }
        return MainActor.assumeIsolated { press(event) }
    }

    @MainActor private func commit() {
        kingy_ime_commit(session)
        update()
    }

    @MainActor private func press(_ event: NSEvent) -> Bool {
        guard let client = client() else { return false }
        switch Int(event.keyCode) {
        case kVK_JIS_Eisu:
            client.selectMode(romanMode)
            return true
        case kVK_JIS_Kana:
            client.selectMode(japaneseMode)
            return true
        default:
            break
        }
        if roman {
            return false
        }
        // 日本語入力で使わないキーは、確定してから入力先に渡す
        guard event.modifierFlags.isDisjoint(with: [.command, .control, .option]), let code = code(event) else {
            commit()
            kingy_ime_reset(session)
            return false
        }
        if !marked, let before = textBeforeCursor(client) {
            let bytes = Array(before.utf8)
            kingy_ime_set_context(session, bytes, bytes.count)
        }
        let handled = kingy_ime_key(session, code, event.modifierFlags.contains(.numericPad))
        update()
        return handled
    }

    private func code(_ event: NSEvent) -> UInt32? {
        let shift = event.modifierFlags.contains(.shift)
        let key: KingyKey
        switch Int(event.keyCode) {
        case kVK_Return, kVK_ANSI_KeypadEnter: key = KINGY_ENTER
        case kVK_Delete: key = KINGY_BACKSPACE
        case kVK_ForwardDelete: key = KINGY_DELETE
        case kVK_Tab: key = shift ? KINGY_BACK_TAB : KINGY_TAB
        case kVK_Escape: key = KINGY_ESCAPE
        case kVK_UpArrow: key = KINGY_UP
        case kVK_DownArrow: key = KINGY_DOWN
        case kVK_LeftArrow: key = shift ? KINGY_SHIFT_LEFT : KINGY_LEFT
        case kVK_RightArrow: key = shift ? KINGY_SHIFT_RIGHT : KINGY_RIGHT
        case kVK_Home: key = KINGY_HOME
        case kVK_End: key = KINGY_END
        case kVK_PageUp: key = KINGY_PAGE_UP
        case kVK_PageDown: key = KINGY_PAGE_DOWN
        case kVK_F6: key = KINGY_F6
        case kVK_F7: key = KINGY_F7
        case kVK_F8: key = KINGY_F8
        case kVK_F9: key = KINGY_F9
        case kVK_F10: key = KINGY_F10
        default:
            guard let scalars = event.characters?.unicodeScalars, scalars.count == 1, let scalar = scalars.first,
                  (0x20...0x7E).contains(scalar.value) else { return nil }
            return scalar.value
        }
        return key.rawValue
    }

    // 読めなければ nil。いつも空を返すアプリもあるので、空も読めなかったことにする
    // （エンジンは、直前に確定した文字を代わりに使う）
    private func textBeforeCursor(_ client: IMKTextInput) -> String? {
        let cursor = client.selectedRange().location
        guard cursor != NSNotFound, cursor > 0 else { return nil }
        let length = min(cursor, contextLength)
        let text = client.attributedSubstring(from: NSRange(location: cursor - length, length: length))?.string
        return text?.isEmpty == false ? text : nil
    }

    // エンジンの状態を、入力先と候補の一覧に反映する
    @MainActor private func update() {
        guard let client = client() else { return }
        let state = kingy_ime_state(session)
        if state.committed.len > 0 {
            client.insertText(string(state.committed), replacementRange: atCursor)
            marked = false
        }
        if state.composition.len > 0 || marked {
            let text = composition(state)
            client.setMarkedText(text, selectionRange: NSRange(location: text.length, length: 0), replacementRange: atCursor)
        }
        marked = state.composition.len > 0
        showCandidates()
        if marked {
            start()
        } else {
            stop()
        }
    }

    private func offset(_ state: KingyState, _ bytes: Int) -> Int {
        string(KingyText(bytes: state.composition.bytes, len: bytes)).utf16.count
    }

    private func composition(_ state: KingyState) -> NSAttributedString {
        let text = NSMutableAttributedString(string: string(state.composition))
        let selected = offset(state, state.selected_start)..<offset(state, state.selected_end)
        let clauses = [0..<selected.lowerBound, selected, selected.upperBound..<text.length].filter { !$0.isEmpty }
        for (index, clause) in clauses.enumerated() {
            let style: NSUnderlineStyle = clause == selected ? .thick : .single
            text.addAttributes([.underlineStyle: style.rawValue, .markedClauseSegment: index], range: NSRange(clause))
        }
        return text
    }

    @MainActor private func showCandidates() {
        let state = kingy_ime_state(session)
        guard state.candidates > 0, let client = client() else {
            CandidateWindow.shared.hide()
            return
        }
        let words = (0..<state.candidates).map { string(kingy_ime_candidate(session, $0)) }
        var line = NSRect.zero
        _ = client.attributes(forCharacterIndex: offset(state, state.selected_start), lineHeightRectangle: &line)
        CandidateWindow.shared.show(words, current: state.current, at: line, above: Int(client.windowLevel())) { [weak self] row in
            guard let self else { return }
            _ = kingy_ime_key(self.session, UInt32(0x31 + row), false)
            self.update()
        }
    }

    // キーを待つ間に、変換の計算を少しずつ進める
    @MainActor private func start() {
        guard timer == nil else { return }
        let timer = Timer(timeInterval: 0.001, target: self, selector: #selector(advance), userInfo: nil, repeats: true)
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    @MainActor private func stop() {
        timer?.invalidate()
        timer = nil
    }

    @MainActor @objc private func advance() {
        var changed = false
        let more = kingy_ime_idle(session, &changed)
        if changed {
            showCandidates()
        }
        if !more {
            stop()
        }
    }
}
