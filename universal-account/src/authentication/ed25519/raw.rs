use near_sdk::env;

use crate::{
    authentication::{verify_key, HashForSigning, Key},
    encoding,
};

pub type Message<T> = super::Message<VerifyKey, T>;

verify_key!(encoding::ed25519::PublicKey);

impl super::Ed25519Variant for VerifyKey {
    const PREFIX: &'static [u8] = b"\x19UAccount Signed Message:\n";
}

impl<T> Key<Message<T>> for VerifyKey {
    fn check_signature(
        &self,
        mws: &super::MessageWithSignature<Message<T>>,
    ) -> Result<(), super::CheckSignatureError> {
        if self.0.is_small_order() {
            return Err(super::CheckSignatureError::InvalidSignature);
        }
        let preimage = mws.message.preimage_for_signing();
        env::ed25519_verify(&mws.signature, &preimage, &self.0)
            .then_some(())
            .ok_or(super::CheckSignatureError::InvalidSignature)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use crate::{
        authentication::{MessageWithSignature, Payload},
        KeyParameters, PayloadExecutionParameters, NEAR_TESTNET_CHAIN_ID,
    };

    use super::*;

    use near_sdk::{env, json_types::U64, AccountId};
    use rstest::{fixture, rstest};
    use solana_sdk::{signature::Keypair, signer::Signer};

    #[fixture]
    fn keypair() -> Keypair {
        let keypair_bytes = [
            174, 47, 154, 16, 202, 193, 206, 113, 199, 190, 53, 133, 169, 175, 31, 56, 222, 53,
            138, 189, 224, 216, 117, 173, 10, 149, 53, 45, 73, 251, 237, 246, 15, 185, 186, 82,
            177, 240, 148, 69, 241, 227, 167, 80, 141, 89, 240, 121, 121, 35, 172, 247, 68, 251,
            226, 218, 48, 63, 176, 109, 168, 89, 238, 135,
        ];
        Keypair::try_from(&keypair_bytes[..]).unwrap()
    }

    #[rstest]
    #[test]
    fn solana_and_near_agree(keypair: Keypair) {
        let message = "The quick brown fox jumps over the lazy dog";

        let signature = keypair.sign_message(message.as_bytes());
        let is_valid_signature = signature.verify(&keypair.pubkey().to_bytes(), message.as_bytes());
        assert!(is_valid_signature);

        let near_verify = env::ed25519_verify(
            signature.as_array(),
            message.as_bytes(),
            keypair.pubkey().as_array(),
        );
        assert!(near_verify);
    }

    #[rstest]
    #[test]
    fn valid_signature(keypair: Keypair) {
        let message = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .with_key_parameters(KeyParameters {
                    block_height: U64(12345),
                    index: U64(0),
                    nonce: U64(0),
                })
                .verifying_contract(AccountId::from_str("account.near").unwrap())
                .build_salt(),
            "Hello, world!",
        ));

        let sol_sig = *keypair
            .sign_message(&message.preimage_for_signing())
            .as_array();

        let message = MessageWithSignature {
            message,
            signature: sol_sig.into(),
            auxiliary: (),
        };

        let key = VerifyKey((*keypair.pubkey().as_array()).into());

        key.verify_signature(message).unwrap();
    }

    #[rstest]
    #[test]
    #[should_panic = "InvalidSignature"]
    fn invalid_signature(keypair: Keypair) {
        let message = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .with_key_parameters(KeyParameters {
                    block_height: U64(12345),
                    index: U64(0),
                    nonce: U64(0),
                })
                .verifying_contract(AccountId::from_str("account.near").unwrap())
                .build_salt(),
            "Hello, world!",
        ));

        let sol_sig = *keypair
            .sign_message(&message.preimage_for_signing())
            .as_array();

        let key = VerifyKey((*keypair.pubkey().as_array()).into());

        let mws = MessageWithSignature {
            message: Message::from_parsed(Payload::new(
                PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                    .with_key_parameters(KeyParameters {
                        block_height: U64(12345),
                        index: U64(0),
                        nonce: U64(1),
                    })
                    .verifying_contract(AccountId::from_str("account.near").unwrap())
                    .build_salt(),
                "Hello, world!",
            )),
            signature: sol_sig.into(),
            auxiliary: (),
        };

        key.verify_signature(mws).unwrap();
    }

    #[rstest]
    #[case::identity([
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ])]
    #[case::identity_sign_flipped([
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x80,
    ])]
    #[case::identity_non_canonical([
        0xee, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ])]
    #[test]
    fn rejects_weak_identity_key_forged_signature(#[case] weak_key: [u8; 32]) {
        let message = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .with_key_parameters(KeyParameters {
                    block_height: U64(12345),
                    index: U64(0),
                    nonce: U64(1),
                })
                .verifying_contract(AccountId::from_str("account.near").unwrap())
                .build_salt(),
            "Forged payload",
        ));

        // R = identity ([1, 0, ...]), s = 0 satisfies [s]B - [k]A == R for any message when A = identity.
        let mut forged_sig = [0u8; 64];
        forged_sig[0] = 1;

        // Prove the underlying host verifier accepts this forged signature without our guard.
        assert!(env::ed25519_verify(
            &forged_sig,
            message.preimage_for_signing(),
            &weak_key,
        ));

        let mws = MessageWithSignature {
            message,
            signature: forged_sig.into(),
            auxiliary: (),
        };

        let key = VerifyKey(weak_key.into());
        assert_eq!(
            key.verify_signature(mws).err(),
            Some(super::super::CheckSignatureError::InvalidSignature),
        );
    }

    #[test]
    fn rejects_all_zero_order_four_key() {
        let weak_key = [0u8; 32];
        let mut forged_sig = [0u8; 64];
        forged_sig[0] = 1; // R = identity, s = 0

        // Find a message where k ≡ 0 (mod 4) so [0]B - [k]A == identity == R under host verify.
        let forged_message = (0u64..1024)
            .find_map(|nonce| {
                let message = Message::from_parsed(Payload::new(
                    PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                        .with_key_parameters(KeyParameters {
                            block_height: U64(12345),
                            index: U64(0),
                            nonce: U64(nonce),
                        })
                        .verifying_contract(AccountId::from_str("account.near").unwrap())
                        .build_salt(),
                    "Forged payload",
                ));
                env::ed25519_verify(&forged_sig, message.preimage_for_signing(), &weak_key)
                    .then_some(message)
            })
            .expect("expected a forged signature to verify under host ed25519_verify for [0; 32]");

        let mws = MessageWithSignature {
            message: forged_message,
            signature: forged_sig.into(),
            auxiliary: (),
        };
        let key = VerifyKey(weak_key.into());
        assert_eq!(
            key.verify_signature(mws).err(),
            Some(super::super::CheckSignatureError::InvalidSignature),
        );
    }
}
