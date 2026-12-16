//! Value the existing Blend USDC allocation with the locally built adapter.
//! The pool, the adapter's storage and the position come from Stellar ledger 66027676.

use kanatoko::mainnet;
use kanatoko::soroban_sdk::{
    self, symbol_short, testutils::Ledger as _, Address, Map, Symbol, TryFromVal, Val,
};

const BLEND_ADAPTER_WASM: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../../target/wasm32-unknown-unknown/release-soroban/templar_soroban_blend_adapter.wasm"
));

// The Blend route in docs/src/vaults.md.
const ADAPTER: &str = "CDWB5P44ESHPS47F4USHICZ4O2IPKCBCRTDDWFXVZZDP7H43MTBQQQZO";
const POOL: &str = "CAJJZSGMMM3PD7N33TAPHGBUGTB43OC73HVIK2L2G6BNGGGYOSSYBXBD";
const USDC: &str = "CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75";
const SCALAR_12: i128 = 1_000_000_000_000;

#[test]
fn total_assets_tracks_the_reserve_rate_on_a_funded_position() {
    mainnet()
        .cache("fixtures/blend-usdc-66027676.json")
        .offline()
        .run(|fork| {
            let env = fork.env();
            let adapter = fork.contract(ADAPTER);
            let asset = fork.contract(USDC);
            let _ = fork.replace_wasm(&adapter, BLEND_ADAPTER_WASM);
            let pool: Address = fork.invoke(&adapter, "pool", ());
            assert_eq!(pool, fork.contract(POOL));

            // Read supply once. Only the local timestamp changes between valuations.
            let positions: Map<Symbol, Map<u32, i128>> =
                fork.invoke(&pool, "get_positions", (adapter.clone(),));
            let supply = positions.get(symbol_short!("supply")).unwrap();
            let start = env.ledger().timestamp();
            for (elapsed, expected) in [(0, 29_382_480_010_i128), (86_400, 29_382_481_283)] {
                env.ledger().set_timestamp(start + elapsed);
                let reserve: Map<Symbol, Map<Symbol, Val>> =
                    fork.invoke(&pool, "get_reserve", (asset.clone(),));
                let config = reserve.get(symbol_short!("config")).unwrap();
                let data = reserve.get(symbol_short!("data")).unwrap();
                let index =
                    u32::try_from_val(env, &config.get(symbol_short!("index")).unwrap()).unwrap();
                let rate =
                    i128::try_from_val(env, &data.get(symbol_short!("b_rate")).unwrap()).unwrap();
                let b_tokens = supply.get(index).unwrap();
                let assets: i128 = fork.invoke(&adapter, "total_assets", (asset.clone(),));
                assert_eq!(assets, b_tokens * rate / SCALAR_12);
                assert_eq!(assets, expected, "USDC valuation at +{elapsed}s");
            }
        })
        .unwrap();
}
