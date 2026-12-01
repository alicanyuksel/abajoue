// The Secure Enclave, as little of it as Abajoue needs. Crypto policy (what is
// wrapped to which key, how keys are derived) lives in Rust; this file only
// does what needs the chip:
//
//   abajoue_enclave_create  a new key, no authentication asked
//   abajoue_enclave_agree   ECDH between that key and some public keys, behind
//                           ONE Touch ID (or Mac password) for the whole batch
//
// Plain C ABI (`@_cdecl`, pointers and lengths) so that nothing but the Swift
// runtime is needed on the Rust side.
//
// The key is created with `.userPresence`: using it needs Touch ID or the Mac
// password, and it only works on this Mac (`ThisDeviceOnly`). Its
// `dataRepresentation` is a handle only this Mac's Secure Enclave can use, so
// it can sit in a plain database row.

import CryptoKit
import Foundation
import LocalAuthentication
import Security

private enum Status {
    static let ok: Int32 = 0
    /// LocalAuthentication said no (cancelled, failed...): `code` is the LAError code.
    static let authentication: Int32 = 1
    /// The blob does not open a key on this Mac any more (corrupted, other Mac, reset).
    static let keyUnusable: Int32 = 2
    /// This Mac has no Secure Enclave, or it refused to make a key.
    static let unavailable: Int32 = 3
    /// Anything else (bad arguments...): `code` is the underlying error code, if any.
    static let failed: Int32 = 4
}

private let publicKeyLength = 65
private let sharedSecretLength = 32

private func accessControl() throws -> SecAccessControl {
    var error: Unmanaged<CFError>?
    guard let control = SecAccessControlCreateWithFlags(
        nil,
        kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        [.privateKeyUsage, .userPresence],
        &error
    ) else {
        throw error!.takeRetainedValue() as Error
    }
    return control
}

private func isAuthenticationError(_ error: Error) -> Bool {
    (error as NSError).domain == LAError.errorDomain
}

/// Makes a key in the Secure Enclave. `blob` (at most `capacity` bytes, the
/// length goes in `blobLength`) is what to store; `publicKey` gets the 65 bytes
/// of its public key (x9.63).
@_cdecl("abajoue_enclave_create")
public func abajoue_enclave_create(
    _ blob: UnsafeMutablePointer<UInt8>,
    _ capacity: Int,
    _ blobLength: UnsafeMutablePointer<Int>,
    _ publicKey: UnsafeMutablePointer<UInt8>,
    _ code: UnsafeMutablePointer<Int>
) -> Int32 {
    code.pointee = 0
    guard SecureEnclave.isAvailable else { return Status.unavailable }
    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: accessControl())
        let handle = key.dataRepresentation
        let pub = key.publicKey.x963Representation
        guard handle.count <= capacity, pub.count == publicKeyLength else { return Status.failed }
        handle.copyBytes(to: blob, count: handle.count)
        pub.copyBytes(to: publicKey, count: pub.count)
        blobLength.pointee = handle.count
        return Status.ok
    } catch {
        code.pointee = (error as NSError).code
        return Status.unavailable
    }
}

/// For each of the `count` public keys in `ephemerals` (65 bytes each, one
/// after the other), writes the ECDH shared secret with the key of `blob`
/// (32 bytes each, one after the other) into `shared`. Asks for Touch ID
/// once, with `reason` as the explanation. Blocks until the user answered:
/// never call it from the main thread.
@_cdecl("abajoue_enclave_agree")
public func abajoue_enclave_agree(
    _ blob: UnsafePointer<UInt8>,
    _ blobLength: Int,
    _ reason: UnsafePointer<CChar>,
    _ ephemerals: UnsafePointer<UInt8>,
    _ count: Int,
    _ shared: UnsafeMutablePointer<UInt8>,
    _ code: UnsafeMutablePointer<Int>
) -> Int32 {
    code.pointee = 0
    let handle = Data(bytes: blob, count: blobLength)

    var peers: [P256.KeyAgreement.PublicKey] = []
    for index in 0..<count {
        let bytes = Data(bytes: ephemerals + index * publicKeyLength, count: publicKeyLength)
        guard let peer = try? P256.KeyAgreement.PublicKey(x963Representation: bytes) else {
            return Status.failed
        }
        peers.append(peer)
    }

    // A blob that is not a key of this Mac is refused here, before a Touch ID
    // prompt that could not lead anywhere. Building the key needs no
    // authentication (using it does).
    let silent = LAContext()
    silent.interactionNotAllowed = true
    do {
        _ = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: handle, authenticationContext: silent)
    } catch {
        code.pointee = (error as NSError).code
        return Status.keyUnusable
    }

    // One authentication, then every ECDH reuses the authenticated context.
    let context = LAContext()
    let reasonText = String(cString: reason)
    var failure: Error?
    let answered = DispatchSemaphore(value: 0)
    do {
        let control = try accessControl()
        context.evaluateAccessControl(control, operation: .useKeyKeyExchange, localizedReason: reasonText) { ok, error in
            if !ok { failure = error ?? NSError(domain: LAError.errorDomain, code: LAError.authenticationFailed.rawValue) }
            answered.signal()
        }
    } catch {
        code.pointee = (error as NSError).code
        return Status.failed
    }
    answered.wait()
    if let failure {
        code.pointee = (failure as NSError).code
        return isAuthenticationError(failure) ? Status.authentication : Status.failed
    }

    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: handle, authenticationContext: context)
        for (index, peer) in peers.enumerated() {
            let secret = try key.sharedSecretFromKeyAgreement(with: peer)
            secret.withUnsafeBytes { bytes in
                let target = shared + index * sharedSecretLength
                bytes.copyBytes(to: UnsafeMutableBufferPointer(start: target, count: sharedSecretLength))
            }
        }
        return Status.ok
    } catch {
        code.pointee = (error as NSError).code
        return isAuthenticationError(error) ? Status.authentication : Status.keyUnusable
    }
}
