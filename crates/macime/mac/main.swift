import Carbon.HIToolbox
import Cocoa
import InputMethodKit

if CommandLine.arguments.contains("--register") {
    exit(TISRegisterInputSource(Bundle.main.bundleURL as CFURL) == noErr ? 0 : 1)
}

let resources = Array((Bundle.main.resourcePath ?? "").utf8)
let userDictionary = Array((NSHomeDirectory() + "/Library/Application Support/KingyIME/userdict.txt").utf8)
guard kingy_ime_open(resources, resources.count, userDictionary, userDictionary.count) else {
    NSLog("KingyIME: 辞書か言語モデルを読めない")
    exit(1)
}
guard let connection = Bundle.main.infoDictionary?["InputMethodConnectionName"] as? String,
      let server = IMKServer(name: connection, bundleIdentifier: Bundle.main.bundleIdentifier) else {
    NSLog("KingyIME: IMKServer を作れない")
    exit(1)
}
withExtendedLifetime(server) {
    NSApplication.shared.run()
}
