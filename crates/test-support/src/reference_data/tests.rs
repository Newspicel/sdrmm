use super::*;

const HERE: &str = "CARGO_MANIFEST_DIR";

#[test]
fn a_directory_that_is_there_is_given() {
    let found = directory(HERE, "this crate").expect("cargo names it");
    assert!(found.join("Cargo.toml").is_file());
}

#[test]
#[should_panic(expected = "is not a file")]
fn a_directory_in_place_of_a_file_fails() {
    file(HERE, "a file");
}

#[test]
fn an_unset_variable_skips() {
    assert_eq!(directory("SDRMM_NO_SUCH_REFERENCE", "nothing"), None);
    assert_eq!(file("SDRMM_NO_SUCH_REFERENCE", "nothing"), None);
}
