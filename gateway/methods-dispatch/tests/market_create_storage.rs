#![allow(
    clippy::unwrap_used,
    reason = "Local RPC fixtures and expected plan shapes should fail these tests immediately"
)]

use near_account_id::AccountId;
use near_api::types::transaction::actions::Action;
use near_api::{NetworkConfig, RPCEndpoint};
use serde_json::{json, Value};
use templar_gateway_core::{GatewayContext, PlanWrite};
use templar_gateway_methods_dispatch::Dispatch;
use templar_gateway_methods_spec::{market, registry};
use templar_gateway_types::ManagedAccountId;
use templar_gateway_types::{common::WriteRequest, NearToken};
use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

const STORAGE_MIN: &str = "1250000000000000000000";

#[tokio::test]
async fn market_create_plans_storage_registration_for_each_nep141_asset() {
    let (ctx, _server) = mock_storage_context().await;

    let request = market_create_request();

    let plan = <Dispatch as PlanWrite<market::Create, GatewayContext>>::plan(request, ctx)
        .await
        .unwrap();

    assert_eq!(plan.steps.len(), 3);
    assert_eq!(plan.steps[0].receiver_id.as_str(), "registry.testnet");
    for (step, token) in plan.steps[1..]
        .iter()
        .zip(["usdt.testnet", "collateral.testnet"])
    {
        assert_eq!(step.receiver_id.as_str(), token);
        let [Action::FunctionCall(call)] = step.actions.as_slice() else {
            panic!("expected one storage_deposit FunctionCall for {token}");
        };
        assert_eq!(call.method_name, "storage_deposit");
        let args: Value = serde_json::from_slice(&call.args).unwrap();
        assert_eq!(args["account_id"], "market.registry.testnet");
        assert_eq!(args["registration_only"], true);
        assert_eq!(
            call.deposit.as_yoctonear(),
            STORAGE_MIN.parse::<u128>().unwrap()
        );
    }
}

async fn mock_storage_context() -> (GatewayContext, MockServer) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &wiremock::Request| {
            let rpc: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(rpc["method"], "query");
            assert_eq!(rpc["params"]["request_type"], "call_function");
            let view = rpc["params"]["method_name"].as_str().unwrap();
            let value = match view {
                "storage_balance_bounds" => json!({ "min": STORAGE_MIN, "max": null }),
                "storage_balance_of" => Value::Null,
                other => panic!("unexpected storage view: {other}"),
            };
            let response = json!({
                "jsonrpc": "2.0",
                "id": rpc["id"].clone(),
                "result": {
                    "block_hash": "11111111111111111111111111111111",
                    "block_height": 1,
                    "logs": [],
                    "result": serde_json::to_vec(&value).unwrap(),
                }
            });
            ResponseTemplate::new(200).set_body_json(response)
        })
        .mount(&server)
        .await;

    let mut network = NetworkConfig::from_rpc_url("test", server.uri().parse().unwrap());
    network.rpc_endpoints[0] = RPCEndpoint::new(server.uri().parse().unwrap()).with_retries(1);
    (GatewayContext::new(network).unwrap(), server)
}

fn market_create_request() -> WriteRequest<market::Create> {
    let configuration: templar_common::market::MarketConfiguration = serde_json::from_value(json!({
        "time_chunk_configuration": {"duration_ms": "600000"},
        "borrow_asset": {"Nep141": "usdt.testnet"},
        "collateral_asset": {"Nep141": "collateral.testnet"},
        "price_oracle_configuration": {
            "account_id": "oracle.testnet",
            "collateral_asset_price_id": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "collateral_asset_decimals": 24,
            "borrow_asset_price_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "borrow_asset_decimals": 6,
            "price_maximum_age_s": 60
        },
        "borrow_mcr_maintenance": "1.4",
        "borrow_mcr_liquidation": "1.33333333333333333333333333333333333333",
        "borrow_asset_maximum_usage_ratio": "0.99",
        "borrow_origination_fee": {"Flat": "0"},
        "borrow_interest_rate_strategy": {
            "Piecewise": {
                "base": "0",
                "optimal": "0.9",
                "rate_1": "0.08888888888888888888888888888888888889",
                "rate_2": "2.4"
            }
        },
        "borrow_maximum_duration_ms": null,
        "borrow_range": {"minimum": "1", "maximum": null},
        "supply_range": {"minimum": "40000", "maximum": null},
        "supply_withdrawal_range": {"minimum": "40000", "maximum": null},
        "supply_withdrawal_fee": {"fee": {"Flat": "0"}, "duration": "0", "behavior": "Fixed"},
        "yield_weights": {"supply": 4, "static": {"revenue.testnet": 1}},
        "protocol_account_id": "revenue.testnet",
        "liquidation_maximum_spread": "0.1"
    }))
    .unwrap();

    WriteRequest {
        signer_account_id: ManagedAccountId::from("signer.testnet".parse::<AccountId>().unwrap()),
        idempotency_key: None,
        body: market::Create {
            target: registry::DeployTarget {
                registry_id: "registry.testnet".parse().unwrap(),
                name: "market".to_owned(),
                version_key: "market@1".to_owned(),
                skip_abi_check: true,
                full_access_keys: None,
                deposit: NearToken::from_near(5),
            },
            configuration,
        },
    }
}
