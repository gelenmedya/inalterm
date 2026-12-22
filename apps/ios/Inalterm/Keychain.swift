import Foundation
import Security

/// The phone's secrets: its device key and the remembered-PIN token of each computer. Only this device, after the
/// first unlock (a token must work when the app reconnects in the background, but never leaves the phone).
enum Keychain {
    private static let service = "com.inalterm.remote"

    static func get(_ account: String) -> Data? {
        let q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var out: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess else { return nil }
        return out as? Data
    }

    static func set(_ account: String, _ data: Data?) {
        let q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(q as CFDictionary)
        guard let data else { return }
        var add = q
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(add as CFDictionary, nil)
    }

    /// The device key, made on first use.
    static func deviceKey() -> Data {
        if let k = get("device-key"), k.count == 32 { return k }
        let k = newDeviceKey()
        set("device-key", k)
        return k
    }
}
