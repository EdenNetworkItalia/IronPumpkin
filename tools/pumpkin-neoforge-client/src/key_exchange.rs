//! The client side of the 26.4 login key exchange (vanilla `SessionKeyExchange`): X25519, keys
//! from HKDF-SHA256, an HMAC integrity signature, and stream IVs from the signature.
//!
//! The server side is `pumpkin_core::server::session_key_exchange`; both follow the same labels.

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};
use sha2::Sha256;
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

const SALT: [i64; 3] = [
    3_195_254_534_265_565_831,
    8_302_438_179_253_405_948,
    6_794_457_759_077_931_664,
];

const DIGEST_SEPARATOR: u8 = b'+';

/// DER prefix of an X.509 `SubjectPublicKeyInfo` for an X25519 key, as Java's `getEncoded` writes it.
const X509_X25519_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

/// What the client sends in its key packet and the ciphers it switches on after
/// `apply_options`.
pub struct ClientKeys {
    pub client_key: Vec<u8>,
    pub signature: [u8; 32],
    pub outbound_key: [u8; 16],
    pub outbound_iv: [u8; 16],
    pub inbound_key: [u8; 16],
    pub inbound_iv: [u8; 16],
}

/// The parameters of the server's key packet.
pub struct ServerOffer<'a> {
    pub server_name: &'a str,
    pub server_key: &'a [u8],
    pub salt: i64,
    pub protocol_version: i32,
    pub authentication_requested: bool,
}

/// Derives the keys of a client named `client_name` with the X25519 scalar `private_key`.
pub fn derive(
    private_key: [u8; 32],
    offer: &ServerOffer<'_>,
    client_name: &str,
) -> Result<ClientKeys, String> {
    let server_point: [u8; 32] = offer
        .server_key
        .strip_prefix(X509_X25519_PREFIX.as_slice())
        .and_then(|point| point.try_into().ok())
        .ok_or("the server key is not an X.509 X25519 key")?;
    let shared_secret = x25519(private_key, server_point);
    if shared_secret == [0; 32] {
        return Err("the server key has a small order".into());
    }
    let mut client_key = X509_X25519_PREFIX.to_vec();
    client_key.extend_from_slice(&x25519(private_key, X25519_BASEPOINT_BYTES));

    let mut salt = Vec::with_capacity(8 * (1 + SALT.len()));
    salt.extend_from_slice(&offer.salt.to_be_bytes());
    for part in SALT {
        salt.extend_from_slice(&part.to_be_bytes());
    }
    let hkdf = Hkdf::<Sha256>::new(Some(&salt), &shared_secret);
    let auth_params = format!("a={};b={client_name}", offer.server_name);
    let connection_params = format!("{auth_params};protocol={}", offer.protocol_version);
    let expand = |label: &str, params: &str, out: &mut [u8]| {
        hkdf.expand(format!("{label};{params}").as_bytes(), out)
            .map_err(|e| e.to_string())
    };
    let mut a_to_b = [0; 16];
    let mut b_to_a = [0; 16];
    let mut integrity = [0; 32];
    expand("a_to_b", &connection_params, &mut a_to_b)?;
    expand("b_to_a", &connection_params, &mut b_to_a)?;
    expand("verify", &auth_params, &mut integrity)?;

    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(&integrity).map_err(|e| e.to_string())?;
    mac.update(&offer.protocol_version.to_be_bytes());
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(&offer.salt.to_be_bytes());
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(&[if offer.authentication_requested { 1 } else { 2 }]);
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(offer.server_name.as_bytes());
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(offer.server_key);
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(client_name.as_bytes());
    mac.update(&[DIGEST_SEPARATOR]);
    mac.update(&client_key);
    let signature: [u8; 32] = mac.finalize().into_bytes().into();

    // Vanilla seeds the IVs with the Java `Arrays.hashCode` of the signature.
    let seed = signature.iter().fold(1i32, |hash, &byte| {
        hash.wrapping_mul(31).wrapping_add(i32::from(byte as i8))
    });
    let mut random = LegacyRand::from_seed(i64::from(seed) as u64);
    let server_to_client = next_iv(&mut random);
    let client_to_server = next_iv(&mut random);
    Ok(ClientKeys {
        client_key,
        signature,
        outbound_key: b_to_a,
        outbound_iv: client_to_server,
        inbound_key: a_to_b,
        inbound_iv: server_to_client,
    })
}

fn next_iv(random: &mut LegacyRand) -> [u8; 16] {
    let mut iv = [0; 16];
    for chunk in iv.chunks_mut(4) {
        let value = random.next_i32();
        for (i, byte) in chunk.iter_mut().enumerate() {
            *byte = (value >> (8 * i)) as u8;
        }
    }
    iv
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scalar bytes `start + 7 * i`.
    fn scalar(start: u8) -> [u8; 32] {
        std::array::from_fn(|i| start.wrapping_add(7 * i as u8))
    }

    /// The vectors of vanilla `SessionKeyExchange` that the server test uses, seen from the
    /// client: the server key from `scalar(1)`, the client key from `scalar(100)`, "Notch".
    #[test]
    fn matches_vanilla_key_exchange() {
        let server_key = hex::decode(
            "302a300506032b656e032100c8feca81be196cdf2cadeabf13c4903d7632dce4955aa68b6e5d9adef54e2616",
        )
        .unwrap();
        let keys = derive(
            scalar(100),
            &ServerOffer {
                server_name: "server",
                server_key: &server_key,
                salt: -1_234_567_890_123_456_789,
                protocol_version: 1_073_742_172,
                authentication_requested: true,
            },
            "Notch",
        )
        .unwrap();
        assert_eq!(
            hex::encode(&keys.client_key),
            "302a300506032b656e032100a2ce93c64b85e78a62d23d888e41770269b04dc5565edd1db54030ae3781ef6e"
        );
        assert_eq!(
            hex::encode(keys.signature),
            "82ea16ffafb1811ca20f4b538fb4ed09e5ecd670eaccbf41f3b7eb474e229804"
        );
        assert_eq!(
            hex::encode(keys.inbound_key),
            "2d1ba8e8b5360180709f60ba95ccf2ef"
        );
        assert_eq!(
            hex::encode(keys.outbound_key),
            "6287334e78899d73f835d1c415e7d96d"
        );
        assert_eq!(
            hex::encode(keys.inbound_iv),
            "fdd517036241fcab3999c85e81ece9ab"
        );
        assert_eq!(
            hex::encode(keys.outbound_iv),
            "5f804ddd27d3711f2c67bae3439469e8"
        );
    }
}
