use near_sdk::env;

use crate::{
    authentication::{verify_key, HashForSigning, Key},
    encoding,
};

pub type Message<T> = super::Message<VerifyKey, T>;

verify_key!(encoding::stellar::PublicKey);

impl super::Ed25519Variant for VerifyKey {
    const PREFIX: &'static [u8] = b"Stellar Signed Message:\n";
}

impl<T> Key<Message<T>> for VerifyKey {
    fn check_signature(
        &self,
        mws: &super::MessageWithSignature<Message<T>>,
    ) -> Result<(), super::CheckSignatureError> {
        if self.0.is_small_order() {
            return Err(super::CheckSignatureError::InvalidSignature);
        }
        let hash = mws.message.hash_for_signing();
        env::ed25519_verify(&mws.signature, hash, &self.0)
            .then_some(())
            .ok_or(super::CheckSignatureError::InvalidSignature)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use near_sdk::{env, json_types::U64, AccountId};

    use crate::{
        authentication::{MessageWithSignature, Payload},
        KeyParameters, PayloadExecutionParameters, NEAR_TESTNET_CHAIN_ID,
    };

    use super::*;

    #[test]
    fn rejects_weak_identity_key_forged_signature() {
        let mut weak_key = [0u8; 32];
        weak_key[0] = 1;

        let message = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .with_key_parameters(KeyParameters {
                    block_height: U64(12345),
                    index: U64(0),
                    nonce: U64(1),
                })
                .verifying_contract(AccountId::from_str("account.near").unwrap())
                .build_salt(),
            "Forged SEP-53 payload",
        ));

        let mut forged_sig = [0u8; 64];
        forged_sig[0] = 1;

        assert!(env::ed25519_verify(
            &forged_sig,
            message.hash_for_signing(),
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
    fn rejects_all_zero_stellar_address_forged_signature() {
        let weak_key = [0u8; 32];
        let mut forged_sig = [0u8; 64];
        forged_sig[0] = 1;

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
                    "Forged SEP-53 payload",
                ));
                env::ed25519_verify(&forged_sig, message.hash_for_signing(), &weak_key)
                    .then_some(message)
            })
            .expect("expected a forged SEP-53 signature to verify under host ed25519_verify for [0; 32]");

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
