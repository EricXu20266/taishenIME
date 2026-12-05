import AppKit
import ApplicationServices
import InputMethodKit
import TaishenHostC

@objc(TaishenInputController)
final class TaishenInputController: IMKInputController {
    fileprivate static let replacement = NSRange(location: NSNotFound, length: 0)
    fileprivate static let caretRange = kAXSelectedTextRangeAttribute as CFString
    private var session: UnsafeMutableRawPointer?

    private var state: UnsafeMutableRawPointer {
        if let session { return session }
        let created = taishen_session_create(Unmanaged.passUnretained(self).toOpaque())!
        session = created
        return created
    }

    deinit {
        if let session { taishen_session_destroy(session) }
    }

    override func activateServer(_ sender: Any!) {
        super.activateServer(sender)
        taishen_session_activate(state, clientPointer(sender))
    }

    override func deactivateServer(_ sender: Any!) {
        if let session { taishen_session_deactivate(session, clientPointer(sender)) }
        super.deactivateServer(sender)
    }

    override func commitComposition(_ sender: Any!) {
        if let session { taishen_session_commit(session, clientPointer(sender)) }
    }

    override func recognizedEvents(_ sender: Any!) -> Int {
        Int(NSEvent.EventTypeMask([.keyDown, .flagsChanged]).rawValue)
    }

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event else { return false }
        return taishen_session_handle(state, Unmanaged.passUnretained(event).toOpaque(),
                                      clientPointer(sender))
    }

    override func menu() -> NSMenu! {
        guard let menu = taishen_session_menu(state) else { return nil }
        return Unmanaged<NSMenu>.fromOpaque(menu).takeRetainedValue()
    }

    override func showPreferences(_ sender: Any!) { taishen_session_command(state, TaishenHostSettings) }
    @objc(toggleMenuLanguage:) private func toggleMenuLanguage(_ sender: Any?) { taishen_session_command(state, TaishenHostLanguage) }
    @objc(toggleMenuTraditional:) private func toggleMenuTraditional(_ sender: Any?) { taishen_session_command(state, TaishenHostTraditional) }
    @objc(toggleMenuShuangpin:) private func toggleMenuShuangpin(_ sender: Any?) { taishen_session_command(state, TaishenHostShuangpin) }
    @objc(toggleMenuPunctuation:) private func toggleMenuPunctuation(_ sender: Any?) { taishen_session_command(state, TaishenHostPunctuation) }
    @objc(toggleToolbar:) private func toggleToolbar(_ sender: Any?) { taishen_session_command(state, TaishenHostToolbar) }
    @objc(toggleVoice:) private func toggleVoice(_ sender: Any?) { taishen_session_command(state, TaishenHostVoice) }
}

private func clientPointer(_ object: Any?) -> UnsafeMutableRawPointer? {
    guard let client = object as? IMKTextInput else { return nil }
    return Unmanaged.passUnretained(client as AnyObject).toOpaque()
}

private func textClient(_ pointer: UnsafeRawPointer) -> IMKTextInput {
    Unmanaged<AnyObject>.fromOpaque(pointer).takeUnretainedValue() as! IMKTextInput
}

private func controller(_ pointer: UnsafeMutableRawPointer) -> TaishenInputController {
    Unmanaged<TaishenInputController>.fromOpaque(pointer).takeUnretainedValue()
}

@_cdecl("taishen_host_client")
func taishenHostClient(_ owner: UnsafeMutableRawPointer) -> UnsafeMutableRawPointer? {
    guard let client = controller(owner).client() else { return nil }
    return Unmanaged.passRetained(client as AnyObject).toOpaque()
}

@_cdecl("taishen_host_bundle")
func taishenHostBundle(_ client: UnsafeRawPointer) -> UnsafeMutableRawPointer? {
    guard let id = textClient(client).bundleIdentifier() else { return nil }
    return Unmanaged.passRetained(id as NSString).toOpaque()
}

@_cdecl("taishen_host_caret")
func taishenHostCaret(_ client: UnsafeRawPointer) -> CGRect {
    var rect = NSRect(x: 0, y: 0, width: 1, height: 18)
    textClient(client).attributes(forCharacterIndex: 0, lineHeightRectangle: &rect)
    return rect
}

@_cdecl("taishen_host_previous_digit")
func taishenHostPreviousDigit(_ pointer: UnsafeRawPointer) -> Bool {
    let client = textClient(pointer)
    let caret = client.selectedRange().location
    guard caret != NSNotFound, caret > 0,
          let byte = client.attributedSubstring(from: NSRange(location: caret - 1, length: 1))?.string.utf8.last else {
        return false
    }
    return (0x30...0x39).contains(byte)
}

@_cdecl("taishen_host_mark")
func taishenHostMark(_ client: UnsafeRawPointer, _ value: UnsafePointer<CChar>) {
    let text = String(cString: value)
    textClient(client).setMarkedText(text, selectionRange: NSRange(location: text.utf16.count, length: 0),
                                    replacementRange: TaishenInputController.replacement)
}

@_cdecl("taishen_host_insert")
func taishenHostInsert(_ client: UnsafeRawPointer, _ value: UnsafePointer<CChar>) {
    textClient(client).insertText(String(cString: value), replacementRange: TaishenInputController.replacement)
}

@_cdecl("taishen_host_insert_pair")
func taishenHostInsertPair(_ pointer: UnsafeRawPointer, _ value: UnsafePointer<CChar>, _ offset: Int, _ marked: Bool) -> Bool {
    let client = textClient(pointer)
    guard AXIsProcessTrusted(), let id = client.bundleIdentifier(), !id.isEmpty,
          let process = NSWorkspace.shared.frontmostApplication, process.bundleIdentifier == id else { return false }
    let application = AXUIElementCreateApplication(process.processIdentifier)
    var focused: CFTypeRef?
    guard AXUIElementCopyAttributeValue(application, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
          let focused, CFGetTypeID(focused) == AXUIElementGetTypeID() else { return false }
    let element = unsafeDowncast(focused, to: AXUIElement.self)
    let attribute = TaishenInputController.caretRange
    var settable = DarwinBoolean(false)
    guard AXUIElementIsAttributeSettable(element, attribute, &settable) == .success, settable.boolValue else { return false }
    let selection = marked ? client.markedRange() : client.selectedRange()
    guard selection.location != NSNotFound else { return false }
    taishenHostInsert(pointer, value)
    var caret = CFRange(location: selection.location + offset, length: 0)
    if let range = AXValueCreate(.cfRange, &caret) {
        _ = AXUIElementSetAttributeValue(element, attribute, range)
    }
    return true
}
