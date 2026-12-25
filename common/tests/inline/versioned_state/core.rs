use near_sdk::{test_utils::VMContextBuilder, testing_env};
use rstest::rstest;

use super::*;

fn context() {
    testing_env!(VMContextBuilder::new().build());
}

#[test]
fn stored_version_defaults_to_zero() {
    context();
    assert_eq!(read_state_version().unwrap(), 0);
}

#[test]
fn malformed_stored_version_errors() {
    context();
    write_state_version(7);
    env::storage_write(VERSION_KEY, &[1, 2, 3]);

    assert!(read_state_version().is_err());
}

#[test]
fn future_stored_version_errors() {
    context();
    write_state_version(9);

    let error = TestState::needs_migration().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error
        .to_string()
        .contains("Stored state version 9 is newer"));
}

struct TestState;

impl StateVersion for TestState {
    const VERSION: u32 = 2;
    type NewArgs = ();

    fn new((): Self::NewArgs) -> VersionedState<Self> {
        VersionedState::new(Self)
    }
}

// A `Migrator` standing in for a real transformer: it advances the stored version from `input`
// to `output`, re-asserting `stored == input` the way `StateTransformer::run` does.
struct MockMigration {
    input: u32,
    output: u32,
}

impl Migrator for MockMigration {
    fn input_version(&self) -> u32 {
        self.input
    }

    fn output_version(&self) -> u32 {
        self.output
    }

    fn run(self) {
        assert_eq!(
            read_state_version().unwrap(),
            self.input,
            "mock migration ran against the wrong stored version",
        );
        write_state_version(self.output);
    }
}

fn m(input: u32, output: u32) -> MockMigration {
    MockMigration { input, output }
}

#[derive(Debug, PartialEq)]
#[near_sdk::near(serializers = [json])]
#[serde(tag = "from_version", rename_all = "snake_case")]
enum TestMigration {
    V0,
    V1,
}

#[test]
fn parse_single_object_is_one_element_chain() {
    let parsed: Vec<TestMigration> = parse_one_or_many(br#"{"from_version":"v0"}"#).unwrap();
    assert_eq!(parsed, vec![TestMigration::V0]);
}

#[test]
fn parse_array_is_multi_element_chain() {
    let parsed: Vec<TestMigration> =
        parse_one_or_many(br#"[{"from_version":"v0"},{"from_version":"v1"}]"#).unwrap();
    assert_eq!(parsed, vec![TestMigration::V0, TestMigration::V1]);
}

#[test]
fn parse_tolerates_leading_whitespace_before_array() {
    let parsed: Vec<TestMigration> =
        parse_one_or_many(b"  \n [{\"from_version\":\"v0\"}]").unwrap();
    assert_eq!(parsed, vec![TestMigration::V0]);
}

#[test]
fn chain_runs_multiple_steps_to_target() {
    context();
    write_state_version(0);

    run_migration_chain(vec![m(0, 1), m(1, 2)], 2).unwrap();

    assert_eq!(read_state_version().unwrap(), 2);
}

#[test]
fn chain_runs_single_step_to_target() {
    context();
    write_state_version(1);

    run_migration_chain(vec![m(1, 2)], 2).unwrap();

    assert_eq!(read_state_version().unwrap(), 2);
}

// Every invalid chain is rejected before any transform runs, so the stored version is left
// untouched. `matches` pins the exact error variant (and its versions) per case.
#[rstest]
#[case::empty(Vec::new(), 2, |e: &_| matches!(e, MigrationChainError::Empty))]
#[case::wrong_start(vec![m(1, 2)], 2, |e: &_| matches!(e, MigrationChainError::StartMismatch { input: 1, stored: 0 }))]
#[case::broken_link(vec![m(0, 1), m(2, 3)], 3, |e: &_| matches!(e, MigrationChainError::LinkMismatch { output: 1, input: 2 }))]
#[case::not_landing_on_target(vec![m(0, 1)], 2, |e: &_| matches!(e, MigrationChainError::EndMismatch { output: 1, target: 2 }))]
fn chain_rejects_invalid(
    #[case] migrations: Vec<MockMigration>,
    #[case] target: u32,
    #[case] matches: fn(&MigrationChainError) -> bool,
) {
    context();
    write_state_version(0);

    let err = run_migration_chain(migrations, target).unwrap_err();
    assert!(matches(&err), "unexpected error variant: {err:?}");
    assert_eq!(
        read_state_version().unwrap(),
        0,
        "no state written on invalid chain"
    );
}
