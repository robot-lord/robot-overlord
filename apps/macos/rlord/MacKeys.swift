// The engine's platform keys on a Mac: the relay identity (`Signers`) and
// the key that wraps everything the engine stores (`Vault`), for one paired
// computer (each remote has its own keys).
//
// As on the phone (apps/ios/rlord/Keys.swift): P-256 keys made in the
// Secure Enclave, never extractable, kept as items of the data protection
// keychain under the app's own keychain access group
// (`<team>.com.robot-lord.rlord.mac`), readable after the first unlock and
// in no backup. The access group needs the app signed by the team with a
// provisioning profile (`cargo xtask app mac` does it; the user's call of
// 2026-12-10 in docs/working/mac-app.md). A build without that group
// (ad hoc, or no team) can't keep keys: remote mode says so and how to fix
// it rather than fall back to files.
//
// Every item is labelled with its remote's folder (`scope`): forgetting a
// remote removes its keys, and at launch keys whose folder is gone (a
// pairing never finished, a demo's scratch folder) are removed (`sweep`).
//
// Without an enclave (an Intel Mac, which rlord doesn't ship for), a debug
// build falls back to software keys in the same keychain and says so
// (`hardware`); a release build refuses to start remote mode.

import CryptoKit
import Foundation
import Security

enum MacKeys {
    /// Keys are made in the Secure Enclave.
    static var hardware: Bool { SecureEnclave.isAvailable }

    static let tagPrefix = "com.robot-lord.rlord.mac.key:"

    static func failure(_ what: String) -> FfiError { FfiError.Failed(message: what) }

    static func failure(_ what: String, _ error: Unmanaged<CFError>?) -> FfiError {
        let detail = error.map { String(describing: $0.takeRetainedValue()) } ?? "unknown error"
        return FfiError.Failed(message: "\(what): \(detail)")
    }

    /// Why a build without a keychain group can't pair, and how to fix it.
    static let unsigned = """
        This build of the app isn't signed for the keychain (it has no keychain access group), \
        so it can't keep this Mac's keys. Build it with `cargo xtask app mac` while signed in to \
        Xcode (Settings, Accounts) with the project's team, or set your own DEVELOPMENT_TEAM in \
        apps/macos/Local.xcconfig.
        """

    /// The app's keychain access group: the first of its signed
    /// `keychain-access-groups`. Nil in a build signed without one.
    static let group: String? = {
        guard let task = SecTaskCreateFromSelf(nil),
              let value = SecTaskCopyValueForEntitlement(task, "keychain-access-groups" as CFString, nil),
              let groups = value as? [String]
        else { return nil }
        return groups.first
    }()

    static func requireGroup() throws -> String {
        guard let group else { throw failure(unsigned) }
        return group
    }

    /// The attributes every query of the app's keys carries.
    static func base(_ group: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassKey,
            kSecUseDataProtectionKeychain as String: true,
            kSecAttrAccessGroup as String: group,
        ]
    }

    static func tag(scope: String, label: String) -> Data {
        Data((tagPrefix + scope + ":" + label).utf8)
    }

    /// Make a P-256 key under `scope` and `label`, replacing any.
    static func create(scope: String, label: String, hardware: Bool) throws -> SecKey {
        let group = try requireGroup()
        delete(scope: scope, label: label)
        var error: Unmanaged<CFError>?
        var privateAttrs: [String: Any] = [
            kSecAttrIsPermanent as String: true,
            kSecAttrApplicationTag as String: tag(scope: scope, label: label),
            kSecAttrLabel as String: scope,
        ]
        var attrs: [String: Any] = [
            kSecAttrKeyType as String: kSecAttrKeyTypeECSECPrimeRandom,
            kSecAttrKeySizeInBits as String: 256,
            kSecUseDataProtectionKeychain as String: true,
            kSecAttrAccessGroup as String: group,
        ]
        if hardware {
            guard let access = SecAccessControlCreateWithFlags(
                nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, .privateKeyUsage, &error)
            else { throw failure("access control", error) }
            privateAttrs[kSecAttrAccessControl as String] = access
            attrs[kSecAttrTokenID as String] = kSecAttrTokenIDSecureEnclave
        } else {
            privateAttrs[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        }
        attrs[kSecPrivateKeyAttrs as String] = privateAttrs
        guard let key = SecKeyCreateRandomKey(attrs as CFDictionary, &error) else {
            throw failure("create key", error)
        }
        return key
    }

    /// The private key under `scope` and `label`; nil only when there is
    /// none. Any other keychain failure throws (a caller that made a new
    /// key over an unreadable one would destroy it).
    static func find(scope: String, label: String) throws -> SecKey? {
        var query = base(try requireGroup())
        query[kSecAttrApplicationTag as String] = tag(scope: scope, label: label)
        query[kSecAttrKeyType as String] = kSecAttrKeyTypeECSECPrimeRandom
        query[kSecReturnRef as String] = true
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let item else {
            throw failure("key \(label): keychain status \(status)")
        }
        return (item as! SecKey)
    }

    static func delete(scope: String, label: String) {
        guard let group else { return }
        var query = base(group)
        query[kSecAttrApplicationTag as String] = tag(scope: scope, label: label)
        SecItemDelete(query as CFDictionary)
    }

    /// Every key of one remote.
    static func wipe(scope: String) {
        guard let group else { return }
        var query = base(group)
        query[kSecAttrLabel as String] = scope
        SecItemDelete(query as CFDictionary)
    }

    /// The scopes that hold keys.
    static func scopes() -> Set<String> {
        guard let group else { return [] }
        var query = base(group)
        query[kSecReturnAttributes as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        var items: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &items) == errSecSuccess,
              let list = items as? [[String: Any]]
        else { return [] }
        return Set(list.compactMap { $0[kSecAttrLabel as String] as? String })
    }

    /// Remove the keys of every remote whose folder is gone.
    static func sweep() {
        for scope in scopes() where !FileManager.default.fileExists(atPath: scope) {
            wipe(scope: scope)
        }
    }

    /// The SEC1 uncompressed public key (65 bytes).
    static func publicKey(_ key: SecKey) throws -> Data {
        var error: Unmanaged<CFError>?
        guard let pub = SecKeyCopyPublicKey(key),
              let bytes = SecKeyCopyExternalRepresentation(pub, &error) as Data?
        else { throw failure("public key", error) }
        return bytes
    }
}

/// The relay identity for one remote's engine (the engine names the labels).
final class MacSigners: Signers, @unchecked Sendable {
    /// The remote's folder: its keys' label.
    let scope: String
    let keysInHardware: Bool

    init(scope: String, hardware: Bool = MacKeys.hardware) {
        self.scope = scope
        self.keysInHardware = hardware
    }

    private func find(_ label: String) throws -> SecKey {
        guard let key = try MacKeys.find(scope: scope, label: "signer." + label) else {
            throw MacKeys.failure("no key \(label)")
        }
        return key
    }

    func create(label: String) throws -> Data {
        try MacKeys.publicKey(
            try MacKeys.create(scope: scope, label: "signer." + label, hardware: keysInHardware))
    }

    func publicKey(label: String) throws -> Data {
        try MacKeys.publicKey(try find(label))
    }

    /// ECDSA P-256 with SHA-256, as ASN.1 DER: the engine converts it.
    func sign(label: String, msg: Data) throws -> Data {
        let key = try find(label)
        var error: Unmanaged<CFError>?
        guard let sig = SecKeyCreateSignature(
            key, .ecdsaSignatureMessageX962SHA256, msg as CFData, &error) as Data?
        else { throw MacKeys.failure("sign", error) }
        return sig
    }

    func delete(label: String) {
        MacKeys.delete(scope: scope, label: "signer." + label)
    }

    func hardware() -> Bool { keysInHardware }
}

/// Wraps one remote's engine files at rest with ECIES to a P-256 key in
/// the enclave (made on first use), as the phone's vault does.
final class MacVault: Vault, @unchecked Sendable {
    private static let label = "vault"
    private static let algorithm = SecKeyAlgorithm.eciesEncryptionCofactorVariableIVX963SHA256AESGCM
    let scope: String
    let keysInHardware: Bool
    private let lock = NSLock()

    init(scope: String, hardware: Bool = MacKeys.hardware) {
        self.scope = scope
        self.keysInHardware = hardware
    }

    private func key() throws -> SecKey {
        lock.lock()
        defer { lock.unlock() }
        if let key = try MacKeys.find(scope: scope, label: Self.label) { return key }
        return try MacKeys.create(scope: scope, label: Self.label, hardware: keysInHardware)
    }

    func seal(plain: Data) throws -> Data {
        let key = try key()
        guard let pub = SecKeyCopyPublicKey(key) else { throw MacKeys.failure("vault: no public key") }
        var error: Unmanaged<CFError>?
        guard let sealed = SecKeyCreateEncryptedData(pub, Self.algorithm, plain as CFData, &error) as Data?
        else { throw MacKeys.failure("seal", error) }
        return sealed
    }

    func unseal(sealed: Data) throws -> Data {
        let key = try key()
        var error: Unmanaged<CFError>?
        guard let plain = SecKeyCreateDecryptedData(key, Self.algorithm, sealed as CFData, &error) as Data?
        else { throw MacKeys.failure("open", error) }
        return plain
    }
}
