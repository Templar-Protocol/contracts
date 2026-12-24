#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("json serialization error: {0}")]
    JsonSerialization(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid transaction hash: {0}")]
    InvalidTransactionHash(String),
    #[error("http request failed: {0}")]
    HttpRequest(String),
    #[error("near query failed: {0}")]
    NearQuery(String),
    #[error("global contract code not found: {0}")]
    GlobalContractCodeNotFound(String),
    #[error("account not found: {0}")]
    AccountNotFound(near_account_id::AccountId),
    #[error("unsupported signer account: {0}")]
    UnsupportedSignerAccount(String),
    #[error("request precondition failed: {0}")]
    RequestPreconditionFailed(String),
    #[error("internal gateway error: {0}")]
    Internal(String),
    #[error("invalid signer key: {0}")]
    InvalidSignerKey(String),
    #[error("near transaction failed: {0}")]
    NearTransaction(String),
    /// The NEAR RPC node refused the signed transaction at pre-inclusion
    /// validation (`INVALID_TRANSACTION`), so it never entered a block. Carries
    /// the raw JSON-RPC error payload (preserving `data`/`TxExecutionError`).
    #[error("near transaction rejected at validation: {0}")]
    TransactionRejected(String),
    #[error("external service failed: {0}")]
    ExternalService(String),
    #[error("unsupported feature: {0}")]
    UnsupportedFeature(String),
    #[error("invalid stored operation: {0}")]
    InvalidStoredOperation(String),
    #[error("startup recovery incomplete: {0}")]
    IncompleteRecovery(String),
    #[error("sql error: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("idempotency key conflict")]
    IdempotencyConflict,
    #[error("actor unavailable: {0}")]
    ActorUnavailable(&'static str),
    #[error("actor error ({actor}): {source}")]
    ActorError {
        actor: &'static str,
        #[source]
        source: actix::MailboxError,
    },
}

pub type GatewayResult<T> = Result<T, GatewayError>;
