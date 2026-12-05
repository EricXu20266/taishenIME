import AppKit
import ApplicationServices
import AVFoundation
import Foundation
import Security
import TaishenHostC
import UniformTypeIdentifiers

@_cdecl("taishen_system_team")
func taishenSystemTeam() -> UnsafeMutableRawPointer? {
    var code: SecStaticCode?
    var information: CFDictionary?
    guard SecStaticCodeCreateWithPath(Bundle.main.bundleURL as CFURL, [], &code) == errSecSuccess,
          let code, SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &information) == errSecSuccess,
          let team = (information as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] as? NSString else { return nil }
    return Unmanaged.passRetained(team).toOpaque()
}

@_cdecl("taishen_system_ax_trusted")
func taishenSystemAXTrusted() -> Bool { AXIsProcessTrusted() }

@_cdecl("taishen_system_dialog")
func taishenSystemDialog(_ owner: UnsafeRawPointer, _ ticket: UInt64, _ request: UnsafePointer<CChar>) {
    let window = Unmanaged<NSWindow>.fromOpaque(owner).takeUnretainedValue()
    let data = Data(String(cString: request).utf8)
    guard let spec = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
          let kind = spec["kind"] as? String, let title = spec["title"] as? String else {
        DispatchQueue.main.async { sendDialog(ticket, nil) }
        return
    }
    if kind == "open" || kind == "save" {
        let panel: NSSavePanel = kind == "open" ? NSOpenPanel() : NSSavePanel()
        panel.title = title
        if let name = spec["name"] as? String { panel.nameFieldStringValue = name }
        let type = spec["type"] as? String
        switch type {
        case "table": panel.allowedContentTypes = [.tabSeparatedText, .plainText]
        case "text": panel.allowedContentTypes = [.plainText]
        case "application": panel.allowedContentTypes = [.applicationBundle]
        default: break
        }
        panel.beginSheetModal(for: window) { response in
            guard response == .OK, let url = panel.url else { sendDialog(ticket, nil); return }
            var result: [String: Any] = ["text": url.path]
            if type == "application", let id = Bundle(url: url)?.bundleIdentifier {
                result["bundle"] = id
                result["name"] = FileManager.default.displayName(atPath: url.path)
            }
            sendDialog(ticket, result)
        }
        return
    }
    let alert = NSAlert()
    alert.messageText = title
    for button in spec["buttons"] as? [String] ?? [] { alert.addButton(withTitle: button) }
    if kind == "confirm" {
        alert.alertStyle = .warning
        alert.informativeText = spec["message"] as? String ?? ""
        alert.buttons.last?.hasDestructiveAction = true
        alert.beginSheetModal(for: window) { response in
            sendDialog(ticket, response == .alertSecondButtonReturn ? [:] : nil)
        }
        return
    }
    let fields = (spec["fields"] as? [[String: Any]] ?? []).compactMap(dialogField)
    if fields.count == 1, fields[0].label == nil {
        alert.accessoryView = fields[0].view
    } else if !fields.isEmpty {
        let grid = NSGridView(views: fields.map { field in
            let label = field.label.map(NSTextField.init(labelWithString:)) ?? NSGridCell.emptyContentView
            return [label, field.view]
        })
        grid.setFrameSize(grid.fittingSize)
        alert.accessoryView = grid
    }
    alert.beginSheetModal(for: window) { response in
        switch response {
        case .alertFirstButtonReturn:
            window.attachedSheet?.makeFirstResponder(nil)
            sendDialog(ticket, ["fields": fields.map { $0.value() }])
        case .alertThirdButtonReturn:
            sendDialog(ticket, ["alternate": true])
        default:
            sendDialog(ticket, nil)
        }
    }
}

private typealias DialogField = (label: String?, view: NSView, value: () -> Any)

private func dialogField(_ spec: [String: Any]) -> DialogField? {
    let label = spec["label"] as? String
    let text = spec["value"] as? String
    switch spec["kind"] as? String {
    case "text":
        let field = NSTextField(string: text ?? "")
        field.frame.size.width = spec["width"] as? CGFloat ?? 290
        field.placeholderString = spec["placeholder"] as? String
        return (label, field, { field.stringValue })
    case "editor":
        let editor = NSTextView()
        editor.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.string = text ?? ""
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 490, height: 320))
        scroll.hasVerticalScroller = true
        scroll.documentView = editor
        editor.frame = scroll.contentView.bounds
        editor.isVerticallyResizable = true
        editor.autoresizingMask = [.width]
        return (label, scroll, { editor.string })
    case "font", "select":
        let field = NSPopUpButton(frame: NSRect(x: 0, y: 0, width: 270, height: 26), pullsDown: false)
        if spec["kind"] as? String == "font" {
            let fonts = NSFontManager.shared.availableFontFamilies.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
            field.addItems(withTitles: [spec["system"] as? String ?? ""] + fonts)
            field.selectItem(at: text.flatMap { fonts.firstIndex(of: $0) }.map { $0 + 1 } ?? 0)
            return (label, field, { (field.indexOfSelectedItem > 0 ? field.titleOfSelectedItem : nil) as Any? ?? NSNull() })
        }
        field.addItems(withTitles: spec["options"] as? [String] ?? [])
        field.selectItem(at: spec["value"] as? Int ?? 0)
        return (label, field, { field.indexOfSelectedItem })
    case "check":
        let field = NSButton(checkboxWithTitle: spec["title"] as? String ?? "", target: nil, action: nil)
        field.state = spec["value"] as? Bool == true ? .on : .off
        return (label, field, { field.state == .on })
    case "color":
        let rgb = spec["value"] as? UInt32 ?? 0
        let well = NSColorWell(frame: NSRect(x: 0, y: 0, width: 52, height: 23))
        well.color = NSColor(srgbRed: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                             blue: CGFloat(rgb & 255) / 255, alpha: 1)
        return (label, well, {
            guard let color = well.color.usingColorSpace(.sRGB) else { return NSNull() }
            return [color.redComponent, color.greenComponent, color.blueComponent].reduce(UInt32(0)) {
                ($0 << 8) | UInt32((min(1, max(0, $1)) * 255).rounded())
            }
        })
    default:
        return nil
    }
}

private func sendDialog(_ ticket: UInt64, _ data: [String: Any]?) {
    DispatchQueue.main.async {
        guard let data, let json = try? JSONSerialization.data(withJSONObject: data) else {
            taishen_settings_dialog_result(ticket, nil)
            return
        }
        String(decoding: json, as: UTF8.self).withCString { taishen_settings_dialog_result(ticket, $0) }
    }
}

@_cdecl("taishen_system_voice_health")
func taishenSystemVoiceHealth(_ ticket: UInt64, _ settings: Bool) {
    let endpoint = URL(string: "http://127.0.0.1:9080/health")!
    let request = URLRequest(url: endpoint, timeoutInterval: 1)
    URLSession.shared.dataTask(with: request) { _, response, _ in
        let ready = (response as? HTTPURLResponse)?.statusCode == 200
        DispatchQueue.main.async { taishen_voice_health_result(ticket, settings, ready) }
    }.resume()
}

@_cdecl("taishen_system_microphone_permission")
func taishenSystemMicrophonePermission(_ ticket: UInt64) {
    AVCaptureDevice.requestAccess(for: .audio) { granted in
        DispatchQueue.main.async { taishen_microphone_permission_result(ticket, granted) }
    }
}

private var microphone: AVAudioEngine?

@_cdecl("taishen_system_microphone_start")
func taishenSystemMicrophoneStart(_ ticket: UInt64) -> Bool {
    let audio = AVAudioEngine()
    let node = audio.inputNode
    let source = node.outputFormat(forBus: 0)
    guard source.sampleRate > 0, source.channelCount > 0,
          let target = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16_000, channels: 1, interleaved: false),
          let converter = AVAudioConverter(from: source, to: target) else { return false }
    node.installTap(onBus: 0, bufferSize: 1024, format: source) { buffer, _ in
        let capacity = AVAudioFrameCount(ceil(Double(buffer.frameLength) * target.sampleRate / source.sampleRate) + 64)
        guard let output = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return }
        var supplied = false
        let result = converter.convert(to: output, error: nil) { _, status in
            status.pointee = supplied ? .noDataNow : .haveData
            if supplied { return nil }
            supplied = true
            return buffer
        }
        guard result != .error, let channel = output.floatChannelData?.pointee, output.frameLength > 0 else { return }
        let frame = Array(UnsafeBufferPointer(start: channel, count: Int(output.frameLength)))
        DispatchQueue.main.async {
            frame.withUnsafeBufferPointer { taishen_microphone_frame(ticket, $0.baseAddress, $0.count) }
        }
    }
    microphone = audio
    do {
        try audio.start()
        return true
    } catch {
        NSLog("[TaishenIME] Could not start audio capture: %@", error.localizedDescription)
        taishenSystemMicrophoneStop()
        return false
    }
}

@_cdecl("taishen_system_microphone_stop")
func taishenSystemMicrophoneStop() {
    guard let audio = microphone else { return }
    microphone = nil
    audio.stop()
    audio.inputNode.removeTap(onBus: 0)
    audio.reset()
}

@_cdecl("taishen_system_show_voice_error")
func taishenSystemShowVoiceError(_ text: UnsafePointer<CChar>) {
    let error = NSError(domain: "TaishenIME.Voice", code: 1, userInfo: [
        NSLocalizedDescriptionKey: String(cString: text)
    ])
    NSAlert(error: error).runModal()
}
