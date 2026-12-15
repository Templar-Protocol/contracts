use crate::{client::NearClient, GatewayError, GatewayResult, ReadNear};

#[derive(Clone, Copy)]
pub struct AccountClient<'a> {
    pub(crate) inner: &'a NearClient,
}

impl AccountClient<'_> {
    pub async fn get(
        &self,
        account_id: near_account_id::AccountId,
    ) -> GatewayResult<near_api::types::account::Account> {
        <NearClient as ReadNear>::view_account(self.inner, account_id).await
    }

    pub async fn access_key(
        &self,
        account_id: near_account_id::AccountId,
        public_key: near_api::types::PublicKey,
    ) -> GatewayResult<near_api::types::transaction::actions::AccessKey> {
        <NearClient as ReadNear>::view_access_key(self.inner, account_id, public_key).await
    }

    pub async fn access_keys(
        &self,
        account_id: near_account_id::AccountId,
    ) -> GatewayResult<
        Vec<(
            near_api::types::PublicKey,
            near_api::types::transaction::actions::AccessKey,
        )>,
    > {
        <NearClient as ReadNear>::view_access_key_list(self.inner, account_id).await
    }

    /// Preserve raw key strings so `ml-dsa-65-hash:` handles survive.
    pub async fn full_access_key_handles(
        &self,
        account_id: near_account_id::AccountId,
    ) -> GatewayResult<Vec<String>> {
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "0",
            "method": "query",
            "params": {
                "request_type": "view_access_key_list",
                "finality": "optimistic",
                "account_id": account_id,
            },
        });
        let mut last_error = None;
        for endpoint in &self.inner.network().rpc_endpoints {
            let mut headers = reqwest::header::HeaderMap::new();
            if let Some(value) = &endpoint.bearer_header {
                let header = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|e| GatewayError::NearQuery(e.to_string()))?;
                headers.insert(reqwest::header::AUTHORIZATION, header.clone());
                headers.insert(reqwest::header::HeaderName::from_static("x-api-key"), header);
            }
            let http = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .default_headers(headers)
                .build()
                .map_err(|e| GatewayError::NearQuery(e.to_string()))?;
            match http.post(endpoint.url.clone()).json(&request).send().await {
                Ok(response) => match response.json::<serde_json::Value>().await {
                    Ok(body) => {
                        if let Some(error) = body.get("error") {
                            last_error = Some(format!("RPC error: {error}"));
                            continue;
                        }
                        let keys = body
                            .pointer("/result/keys")
                            .and_then(|v| v.as_array())
                            .ok_or_else(|| GatewayError::NearQuery("missing result.keys".into()))?;
                        return Ok(keys
                            .iter()
                            .filter(|key| key.pointer("/access_key/permission").and_then(|p| p.as_str()) == Some("FullAccess"))
                            .filter_map(|key| key.get("public_key").and_then(|p| p.as_str()).map(str::to_owned))
                            .collect());
                    }
                    Err(error) => last_error = Some(error.to_string()),
                },
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        Err(GatewayError::NearQuery(last_error.unwrap_or_else(|| "no RPC endpoints".into())))
    }
}
