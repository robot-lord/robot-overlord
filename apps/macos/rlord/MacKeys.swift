// The engine's platform keys on a Mac: the relay identity (`Signers`) and
// the key that wraps everything the engine stores (`Vault`), for one paired
// computer (each remote has its own folder, so its own keys).
//
// Both are P-256 keys made in the Secure Enclave with CryptoKit. A Mac app
// can keep an enclave key in the keychain only with an application
// identifier, which needs a provisioning profile even outside the App
// Store (risk 2 in docs/working/mac-app.md: an ad hoc build gets
// errSecMissingEntitlement). So the key stays in the enclave and the app
// keeps CryptoKit's handle to it (`dataRepresentation`: a blob only this
// Mac's enclave can use, never the key) in a file of the remote's folder,
// readable by this user alone. The private key never leaves the enclave;
// unlike the phone's keychain item, another program of the same user on
// this Mac could use the handle (the user's call, recorded in the plan).
//
// Without an enclave (an Intel Mac, which rlord doesn't ship for), a debug
// build falls back to software keys and says so (`hardware`); a release
// build refuses to start remote mode.

import CryptoKit
import Foundation

enum MacKeys {
    /// Keys are made in the Secure Enclave.
    static var hardware: Bool { SecureEnclave.isAvailable }

    /// A label as a file name: letters, digits, `.`, `_`, `-` only.
    static func fileName(_ label: String) -> String? {
        let ok = !label.isEmpty && label.count <= 100
            && label.unicodeScalars.allSatisfy {
                CharacterSet.alphanumerics.contains($0) && $0.isASCII || "._-".unicodeScalars.contains($0)
            }
            && !label.hasPrefix(".")
        return ok ? label + ".key" : nil
    }

    static func failure(_ what: String) -> FfiError { FfiError.Failed(message: what) }

    /// Write `data` to `url` readable by this user only, atomically.
    static func write(_ data: Data, to url: URL) throws {
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700])
        try data.write(to: url, options: [.atomic])
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
}

/// A signing key: the enclave's, or (debug, no enclave) software.
enum SigningKey {
    case enclave(SecureEnclave.P256.Signing.PrivateKey)
    case software(P256.Signing.PrivateKey)

    static func make(hardware: Bool) throws -> SigningKey {
        hardware ? .enclave(try SecureEnclave.P256.Signing.PrivateKey()) : .software(P256.Signing.PrivateKey())
    }

    static func load(_ data: Data, hardware: Bool) throws -> SigningKey {
        hardware
            ? .enclave(try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: data))
            : .software(try P256.Signing.PrivateKey(rawRepresentation: data))
    }

    /// What the file keeps: the enclave's handle, or the software key.
    var stored: Data {
        switch self {
        case .enclave(let k): k.dataRepresentation
        case .software(let k): k.rawRepresentation
        }
    }

    /// The SEC1 uncompressed public key (65 bytes).
    var publicKey: Data {
        switch self {
        case .enclave(let k): k.publicKey.x963Representation
        case .software(let k): k.publicKey.x963Representation
        }
    }

    /// ECDSA P-256 with SHA-256, as ASN.1 DER (the engine converts it).
    func sign(_ msg: Data) throws -> Data {
        switch self {
        case .enclave(let k): try k.signature(for: msg).derRepresentation
        case .software(let k): try k.signature(for: msg).derRepresentation
        }
    }
}

/// The relay identity for one remote's engine (the engine names the labels).
final class MacSigners: Signers, @unchecked Sendable {
    let dir: URL
    let keysInHardware: Bool
    private let lock = NSLock()

    init(dir: URL, hardware: Bool = MacKeys.hardware) {
        self.dir = dir
        self.keysInHardware = hardware
    }

    private func url(_ label: String) throws -> URL {
        guard let name = MacKeys.fileName(label) else { throw MacKeys.failure("bad key label \(label)") }
        return dir.appendingPathComponent(name)
    }

    private func find(_ label: String) throws -> SigningKey {
        let u = try url(label)
        guard let data = try? Data(contentsOf: u) else { throw MacKeys.failure("no key \(label)") }
        do {
            return try SigningKey.load(data, hardware: keysInHardware)
        } catch {
            throw MacKeys.failure("key \(label): \(error)")
        }
    }

    func create(label: String) throws -> Data {
        lock.lock()
        defer { lock.unlock() }
        let key = try SigningKey.make(hardware: keysInHardware)
        try MacKeys.write(key.stored, to: try url(label))
        return key.publicKey
    }

    func publicKey(label: String) throws -> Data {
        lock.lock()
        defer { lock.unlock() }
        return try find(label).publicKey
    }

    func sign(label: String, msg: Data) throws -> Data {
        lock.lock()
        let key: SigningKey
        do {
            key = try find(label)
        } catch {
            lock.unlock()
            throw error
        }
        lock.unlock()
        return try key.sign(msg)
    }

    func delete(label: String) {
        lock.lock()
        defer { lock.unlock() }
        if let u = try? url(label) { try? FileManager.default.removeItem(at: u) }
    }

    func hardware() -> Bool { keysInHardware }
}

/// Wraps one remote's engine files at rest: ECIES to a P-256 key in the
/// enclave (made on first use). A sealed file is
/// `1 | ephemeral public key (65) | AES-GCM nonce, text, tag`, the AES key
/// HKDF-SHA256 of the ECDH secret (salt: both public keys).
final class MacVault: Vault, @unchecked Sendable {
    let dir: URL
    let keysInHardware: Bool
    private let lock = NSLock()
    static let version: UInt8 = 1
    static let info = Data("rlord mac vault v1".utf8)

    init(dir: URL, hardware: Bool = MacKeys.hardware) {
        self.dir = dir
        self.keysInHardware = hardware
    }

    private var keyURL: URL { dir.appendingPathComponent("vault.key") }

    /// The vault's key agreement key: (the shared secret with `peer`, its public key).
    private enum Key {
        case enclave(SecureEnclave.P256.KeyAgreement.PrivateKey)
        case software(P256.KeyAgreement.PrivateKey)

        var publicKey: P256.KeyAgreement.PublicKey {
            switch self {
            case .enclave(let k): k.publicKey
            case .software(let k): k.publicKey
            }
        }

        func secret(with peer: P256.KeyAgreement.PublicKey) throws -> SharedSecret {
            switch self {
            case .enclave(let k): try k.sharedSecretFromKeyAgreement(with: peer)
            case .software(let k): try k.sharedSecretFromKeyAgreement(with: peer)
            }
        }
    }

    private func key() throws -> Key {
        lock.lock()
        defer { lock.unlock() }
        if let data = try? Data(contentsOf: keyURL) {
            do {
                return keysInHardware
                    ? .enclave(try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: data))
                    : .software(try P256.KeyAgreement.PrivateKey(rawRepresentation: data))
            } catch {
                throw MacKeys.failure("vault key: \(error)")
            }
        }
        let made: Key
        let stored: Data
        if keysInHardware {
            let k = try SecureEnclave.P256.KeyAgreement.PrivateKey()
            (made, stored) = (.enclave(k), k.dataRepresentation)
        } else {
            let k = P256.KeyAgreement.PrivateKey()
            (made, stored) = (.software(k), k.rawRepresentation)
        }
        try MacKeys.write(stored, to: keyURL)
        return made
    }

    static func aesKey(_ secret: SharedSecret, eph: Data, vault: Data) -> SymmetricKey {
        secret.hkdfDerivedSymmetricKey(
            using: SHA256.self, salt: eph + vault, sharedInfo: info, outputByteCount: 32)
    }

    func seal(plain: Data) throws -> Data {
        let k = try key()
        let eph = P256.KeyAgreement.PrivateKey()
        let ephPub = eph.publicKey.x963Representation
        let secret = try eph.sharedSecretFromKeyAgreement(with: k.publicKey)
        let aes = Self.aesKey(secret, eph: ephPub, vault: k.publicKey.x963Representation)
        guard let box = try AES.GCM.seal(plain, using: aes).combined else {
            throw MacKeys.failure("seal")
        }
        return Data([Self.version]) + ephPub + box
    }

    func unseal(sealed: Data) throws -> Data {
        let b = [UInt8](sealed)
        guard b.count > 1 + 65 + 12 + 16, b[0] == Self.version else { throw MacKeys.failure("open: not a sealed file") }
        let ephPub = Data(b[1..<66])
        let k = try key()
        do {
            let peer = try P256.KeyAgreement.PublicKey(x963Representation: ephPub)
            let secret = try k.secret(with: peer)
            let aes = Self.aesKey(secret, eph: ephPub, vault: k.publicKey.x963Representation)
            return try AES.GCM.open(AES.GCM.SealedBox(combined: Data(b[66...])), using: aes)
        } catch {
            throw MacKeys.failure("open: \(error)")
        }
    }
}
