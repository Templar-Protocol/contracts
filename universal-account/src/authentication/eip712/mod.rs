use alloy::sol_types::Eip712Domain;
use near_sdk::{
    near,
    serde::{self, de::DeserializeOwned, Serialize},
};

use super::{
    verify_key, with_raw_string::WithRawString, CheckSignatureError, ExecutionContextProvider, Key,
    MessageWithValidSignature, Payload, SignableMessage,
};

verify_key!(crate::encoding::ethereum::Address);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[near(serializers = [json])]
#[serde(bound = "T: DeserializeOwned")]
pub struct Message<T>(pub WithRawString<Payload<T>>);

impl<T> Message<T> {
    pub fn from_parsed(payload: Payload<T>) -> Self
    where
        T: Serialize,
    {
        Self(WithRawString::from_parsed(payload))
    }
}

impl<T: serde::Serialize> SignableMessage for Message<T> {
    type Key = VerifyKey;
    type Signature = crate::encoding::ethereum::Signature;
    type Auxiliary = ();
}

impl<T: serde::Serialize> Key<Message<T>> for VerifyKey {
    fn check_signature(
        &self,
        mws: &super::MessageWithSignature<Message<T>>,
    ) -> Result<(), CheckSignatureError> {
        let calculated_domain = Eip712Domain::from(mws.message.0.parsed.parameters());

        let prehash = mws.message.eip712_prehash(&calculated_domain);

        let recovered_address = mws
            .signature
            .0
            .recover_address_from_prehash(&prehash)
            .map_err(CheckSignatureError::other)?;

        (recovered_address == self.0 .0)
            .then_some(())
            .ok_or(CheckSignatureError::InvalidSignature)
    }
}

impl<T: serde::Serialize> Message<T> {
    /// Computes the EIP-712 signing hash directly over the borrowed raw JSON
    /// envelope without cloning it into `solidity::Payload`.
    pub fn eip712_prehash(&self, domain: &Eip712Domain) -> alloy::primitives::FixedBytes<32> {
        // Equivalent to `solidity::Payload { payload: self.0.raw.clone() }.eip712_signing_hash(domain)`.
        let mut struct_input = [0u8; 64];
        struct_input[..32]
            .copy_from_slice(alloy::primitives::keccak256(b"Payload(string payload)").as_slice());
        struct_input[32..]
            .copy_from_slice(alloy::primitives::keccak256(self.0.raw.as_bytes()).as_slice());
        let struct_hash = alloy::primitives::keccak256(struct_input);

        let mut digest_input = [0u8; 2 + 32 + 32];
        digest_input[0] = 0x19;
        digest_input[1] = 0x01;
        digest_input[2..34].copy_from_slice(domain.hash_struct().as_slice());
        digest_input[34..66].copy_from_slice(struct_hash.as_slice());
        alloy::primitives::keccak256(digest_input)
    }

    /// # Errors
    ///
    /// - Signing errors
    #[cfg(any(test, feature = "signing"))]
    pub fn sign(
        self,
        key: &alloy::signers::local::PrivateKeySigner,
    ) -> Result<super::MessageWithSignature<Self>, alloy::signers::Error> {
        use alloy::signers::SignerSync;
        let domain = Eip712Domain::from(self.0.parsed.parameters());
        let signature = key.sign_hash_sync(&self.eip712_prehash(&domain))?;
        Ok(super::MessageWithSignature {
            message: self,
            signature: signature.into(),
            auxiliary: (),
        })
    }
}

impl<T: serde::Serialize> ExecutionContextProvider for MessageWithValidSignature<Message<T>> {
    type Payload = T;

    fn payload(self) -> Payload<Self::Payload> {
        self.0.message.0.parsed
    }

    fn origin(&self) -> Option<&str> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use alloy::signers::local::PrivateKeySigner;
    use near_sdk::{serde_json, AccountId};

    use crate::{
        authentication::payload::Payload,
        transaction::{Action, Transaction},
        PayloadExecutionParameters, NEAR_TESTNET_CHAIN_ID,
    };

    use super::*;

    #[test]
    fn serialization() {
        let m = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .zero()
                .verifying_contract(AccountId::from_str("account_id").unwrap())
                .build_salt(),
            "hello, world".to_string(),
        ));

        let json = serde_json::to_string(&m).unwrap();

        eprintln!("{json:?}");

        let parsed: Message<String> = serde_json::from_str(&json).unwrap();

        assert_eq!(m, parsed);
    }

    fn signer() -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&[0x55_u8; 32].into()).unwrap()
    }

    fn signer2() -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&[0x66_u8; 32].into()).unwrap()
    }

    fn message() -> Message<Box<[Transaction]>> {
        Message::from_parsed(Payload::new(
            PayloadExecutionParameters::new_empty("account_id".parse().unwrap()),
            vec![Transaction {
                receiver_id: "receiver".parse().unwrap(),
                actions: vec![Action::CreateAccount].into_boxed_slice(),
            }]
            .into_boxed_slice(),
        ))
    }

    #[test]
    fn sign_message() {
        let signer = signer();
        let message = message();

        let mws = message.sign(&signer).unwrap();

        let verify_key = VerifyKey(signer.address().into());

        verify_key.verify_signature(mws).unwrap();
    }

    #[test]
    #[should_panic = "InvalidSignature"]
    fn sign_message_fail_signer() {
        let signer = signer();
        let message = message();

        let mws = message.sign(&signer).unwrap();

        let verify_key = VerifyKey(signer2().address().into());

        verify_key.verify_signature(mws).unwrap();
    }

    #[test]
    #[should_panic = "InvalidSignature"]
    fn sign_message_fail_message() {
        let signer = signer();
        let message = message();

        let mut mws = message.sign(&signer).unwrap();

        let verify_key = VerifyKey(signer.address().into());

        let mut payload_parsed = mws.message.0.parsed;
        payload_parsed.payload_mut()[0].receiver_id = "different".parse().unwrap();
        mws.message.0 = WithRawString::from_parsed(payload_parsed);

        verify_key.verify_signature(mws).unwrap();
    }

    #[test]
    #[should_panic = "InvalidSignature"]
    fn sign_message_fail_domain() {
        let signer = signer();
        let message = message();

        let mut mws = message.sign(&signer).unwrap();

        let verify_key = VerifyKey(signer.address().into());

        let mut parameters = mws.message.0.parsed.parameters();
        parameters.name = Some("different".to_string());
        mws.message.0 =
            WithRawString::from_parsed(Payload::new(parameters, mws.message.0.parsed.payload()));

        verify_key.verify_signature(mws).unwrap();
    }

    #[test]
    fn eip712_prehash_matches_solidity_payload() {
        use alloy::sol_types::SolStruct;

        let msg = message();
        let domain = Eip712Domain::from(msg.0.parsed.parameters());
        let expected = super::super::solidity::Payload {
            payload: msg.0.raw.clone(),
        }
        .eip712_signing_hash(&domain);
        assert_eq!(msg.eip712_prehash(&domain), expected);

        let full_msg = Message::from_parsed(Payload::new(
            PayloadExecutionParameters::builder(NEAR_TESTNET_CHAIN_ID)
                .zero()
                .verifying_contract(AccountId::from_str("account_id").unwrap())
                .build_salt(),
            "x".repeat(4096),
        ));
        let full_domain = Eip712Domain::from(full_msg.0.parsed.parameters());
        let full_expected = super::super::solidity::Payload {
            payload: full_msg.0.raw.clone(),
        }
        .eip712_signing_hash(&full_domain);
        assert_eq!(full_msg.eip712_prehash(&full_domain), full_expected);
    }
}
