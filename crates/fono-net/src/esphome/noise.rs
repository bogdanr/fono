// SPDX-License-Identifier: GPL-3.0-only
//! The Noise handshake ESPHome's native API encrypts with:
//! `Noise_NNpsk0_25519_ChaChaPoly_SHA256`. Both sides hold the device's
//! 32-byte API key; each adds a fresh X25519 key, so a recorded session
//! cannot be decrypted later even with the API key.
//!
//! Written on the primitives `ring` already brings into the binary for TLS.
//! See <https://noiseprotocol.org/noise.html> for the rules the names below
//! come from.

use anyhow::{anyhow, bail, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::{digest, hmac};

const PROTOCOL: &[u8] = b"Noise_NNpsk0_25519_ChaChaPoly_SHA256";
/// ESPHome mixes this in before the handshake starts.
const PROLOGUE: &[u8] = b"NoiseAPIInit\0\0";
/// Length of a public key, of a hash and of a cipher key.
const LEN: usize = 32;
/// Length of the authentication tag after each ciphertext.
pub const TAG: usize = 16;

type Block = [u8; LEN];

/// One direction of an encrypted connection.
pub struct Cipher {
    key: LessSafeKey,
    counter: u64,
}

impl Cipher {
    fn new(key: &Block) -> Self {
        let key = UnboundKey::new(&CHACHA20_POLY1305, key).expect("a 32-byte key");
        Self { key: LessSafeKey::new(key), counter: 0 }
    }

    fn nonce(&mut self) -> Nonce {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.counter.to_le_bytes());
        self.counter += 1;
        Nonce::assume_unique_for_key(nonce)
    }

    /// Encrypt `data` in place and append the tag.
    pub fn seal(&mut self, data: &mut Vec<u8>) -> Result<()> {
        self.seal_with(&[], data)
    }

    fn seal_with(&mut self, associated: &[u8], data: &mut Vec<u8>) -> Result<()> {
        let nonce = self.nonce();
        self.key
            .seal_in_place_append_tag(nonce, Aad::from(associated), data)
            .map_err(|_| anyhow!("encryption failed"))
    }

    /// Decrypt `data` in place and check its tag; returns the plaintext.
    pub fn open<'a>(&mut self, data: &'a mut [u8]) -> Result<&'a mut [u8]> {
        self.open_with(&[], data)
    }

    fn open_with<'a>(&mut self, associated: &[u8], data: &'a mut [u8]) -> Result<&'a mut [u8]> {
        let nonce = self.nonce();
        self.key
            .open_in_place(nonce, Aad::from(associated), data)
            .map_err(|_| anyhow!("the data does not match the encryption key"))
    }
}

/// The running state of a handshake: the chaining key, the transcript hash
/// and, once the API key is mixed in, a cipher for the handshake payloads.
struct Handshake {
    chaining: Block,
    hash: Block,
    cipher: Option<Cipher>,
}

impl Handshake {
    /// The state both sides start from, with the API key mixed in (`psk0`).
    fn new(api_key: &Block) -> Self {
        let hash = sha256(&[PROTOCOL]);
        let mut state = Self { chaining: hash, hash, cipher: None };
        state.mix_hash(PROLOGUE);
        let [chaining, hash, key] = hkdf(&state.chaining, api_key);
        state.chaining = chaining;
        state.mix_hash(&hash);
        state.cipher = Some(Cipher::new(&key));
        state
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.hash = sha256(&[&self.hash, data]);
    }

    fn mix_key(&mut self, material: &[u8]) {
        let [chaining, key, _] = hkdf(&self.chaining, material);
        self.chaining = chaining;
        self.cipher = Some(Cipher::new(&key));
    }

    /// A public key travels in the clear and goes into both the hash and,
    /// because an API key is in use, the key.
    fn mix_public_key(&mut self, public: &[u8]) {
        self.mix_hash(public);
        self.mix_key(public);
    }

    /// The (empty) payload of a handshake message: only its tag is sent.
    fn seal_payload(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let mut tag = Vec::new();
        let hash = self.hash;
        self.cipher.as_mut().expect("keyed by the API key").seal_with(&hash, &mut tag)?;
        self.mix_hash(&tag);
        out.extend_from_slice(&tag);
        Ok(())
    }

    fn open_payload(&mut self, payload: &[u8]) -> Result<()> {
        let hash = self.hash;
        let mut data = payload.to_vec();
        self.cipher.as_mut().expect("keyed by the API key").open_with(&hash, &mut data)?;
        self.mix_hash(payload);
        Ok(())
    }

    /// The two transport ciphers: the initiator's sending one first.
    fn split(&self) -> (Cipher, Cipher) {
        let [first, second, _] = hkdf(&self.chaining, &[]);
        (Cipher::new(&first), Cipher::new(&second))
    }
}

fn sha256(parts: &[&[u8]]) -> Block {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish().as_ref().try_into().expect("SHA-256 is 32 bytes")
}

/// Noise's HKDF: three blocks derived from the chaining key and `material`.
fn hkdf(chaining: &Block, material: &[u8]) -> [Block; 3] {
    let sign = |key: &[u8], parts: &[&[u8]]| -> Block {
        let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
        for part in parts {
            context.update(part);
        }
        context.sign().as_ref().try_into().expect("HMAC-SHA-256 is 32 bytes")
    };
    let secret = sign(chaining, &[material]);
    let first = sign(&secret, &[&[1]]);
    let second = sign(&secret, &[&first, &[2]]);
    let third = sign(&secret, &[&second, &[3]]);
    [first, second, third]
}

fn new_key() -> Result<(EphemeralPrivateKey, Vec<u8>)> {
    let rng = ring::rand::SystemRandom::new();
    let private =
        EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| anyhow!("no random source"))?;
    let public = private.compute_public_key().map_err(|_| anyhow!("no public key"))?;
    Ok((private, public.as_ref().to_vec()))
}

fn shared_secret(private: EphemeralPrivateKey, peer: &[u8]) -> Result<Block> {
    agree_ephemeral(private, &UnparsedPublicKey::new(&X25519, peer), |secret| {
        secret.try_into().expect("an X25519 secret is 32 bytes")
    })
    .map_err(|_| anyhow!("bad public key from the other side"))
}

/// The side that opens the connection: Fono.
pub struct Initiator {
    state: Handshake,
    private: EphemeralPrivateKey,
}

impl Initiator {
    /// Start a handshake; returns the first message to send.
    pub fn start(api_key: &Block) -> Result<(Self, Vec<u8>)> {
        let mut state = Handshake::new(api_key);
        let (private, mut message) = new_key()?;
        state.mix_public_key(&message);
        state.seal_payload(&mut message)?;
        Ok((Self { state, private }, message))
    }

    /// Read the device's answer; returns the ciphers to `(send, receive)`
    /// with. Fails if the device holds another API key.
    pub fn finish(mut self, message: &[u8]) -> Result<(Cipher, Cipher)> {
        if message.len() != LEN + TAG {
            bail!("handshake answer of {} bytes", message.len());
        }
        let (their_public, payload) = message.split_at(LEN);
        self.state.mix_public_key(their_public);
        self.state.mix_key(&shared_secret(self.private, their_public)?);
        self.state.open_payload(payload)?;
        Ok(self.state.split())
    }
}

/// The device's side of the handshake, for stand-in devices in tests:
/// answer the initiator's first `message`. Returns the answer and the
/// ciphers to `(send, receive)` with.
pub fn respond(api_key: &Block, message: &[u8]) -> Result<(Vec<u8>, Cipher, Cipher)> {
    if message.len() != LEN + TAG {
        bail!("handshake message of {} bytes", message.len());
    }
    let mut state = Handshake::new(api_key);
    let (their_public, payload) = message.split_at(LEN);
    state.mix_public_key(their_public);
    state.open_payload(payload)?;
    let (private, mut answer) = new_key()?;
    state.mix_public_key(&answer);
    state.mix_key(&shared_secret(private, their_public)?);
    state.seal_payload(&mut answer)?;
    let (theirs, ours) = state.split();
    Ok((answer, ours, theirs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_agree_and_messages_cross() {
        let key = [7u8; 32];
        let (initiator, first) = Initiator::start(&key).unwrap();
        let (answer, mut device_send, mut device_receive) = respond(&key, &first).unwrap();
        let (mut send, mut receive) = initiator.finish(&answer).unwrap();

        for text in ["hello", "again"] {
            let mut data = text.as_bytes().to_vec();
            send.seal(&mut data).unwrap();
            assert_eq!(data.len(), text.len() + TAG);
            assert_eq!(device_receive.open(&mut data).unwrap(), text.as_bytes());
        }
        let mut data = b"from the device".to_vec();
        device_send.seal(&mut data).unwrap();
        assert_eq!(receive.open(&mut data).unwrap(), b"from the device");
    }

    #[test]
    fn another_api_key_is_rejected_by_both_sides() {
        let (_, first) = Initiator::start(&[7u8; 32]).unwrap();
        assert!(respond(&[8u8; 32], &first).is_err());

        // A device that answers although it holds another key.
        let (initiator, _) = Initiator::start(&[7u8; 32]).unwrap();
        let (_, other_first) = Initiator::start(&[8u8; 32]).unwrap();
        let (answer, ..) = respond(&[8u8; 32], &other_first).unwrap();
        assert!(initiator.finish(&answer).is_err());
    }

    /// The state after the API key is mixed in, for the key 00 01 … 1f.
    /// Expected values computed with Python's `hashlib` and `hmac`.
    #[test]
    fn the_starting_state_matches_an_independent_computation() {
        let key: Block = std::array::from_fn(|i| i as u8);
        let state = Handshake::new(&key);
        let hex =
            |bytes: &[u8]| bytes.iter().fold(String::new(), |hex, b| hex + &format!("{b:02x}"));
        assert_eq!(
            hex(&state.chaining),
            "9b4711ec9740e2ed66c6b7dd318498a099fb3af117ed91c3afe7be34409d7e10"
        );
        assert_eq!(
            hex(&state.hash),
            "55cbb607f895118b2b5089a0f5fb1e5f756165fa3f57163d0ccbcbd87dbc44aa"
        );
    }
}
