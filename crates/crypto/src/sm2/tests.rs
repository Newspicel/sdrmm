use super::{Sm2PrivateKey, sm2_wrap};
use crate::{hex, hex_string};

const PRIVATE: &str = "3945208f7b2144b13f36e38ac6d39f95889393692860b51a42fb81ef4df7c5b8";
const PUBLIC: &str = "09f9df311e5421a150dd7d161e4bc5c672179fad1833fc076bb08ff356f35020\
                      ccea490ce26775a52dc6ea718cc1aa600aed05fbf35e084a6632f6072da9ad13";
const ONE_TIME: &str = "59276e27d506861a16680f3ad9c02dccef3cc1fa3cdbe4ce6d54b80deac1bc21";
const GENERATOR: &str = "32c4ae2c1f1981195f9904466a39c9948fe30bbff2660be1715a4589334c74c7\
                         bc3736a2f4f6779c59bdcee36b692153d0a9877cc62a474002df32e52139f0a0";

fn bytes<const LEN: usize>(text: &str) -> [u8; LEN] {
    hex(text).unwrap().try_into().unwrap()
}

fn key(text: &str) -> Sm2PrivateKey {
    Sm2PrivateKey::new(bytes(text)).unwrap()
}

#[test]
fn the_standard_encryption_example_wraps_and_unwraps() {
    let public = key(PRIVATE).public_key().unwrap();
    assert_eq!(hex_string(&public), PUBLIC);
    let wrapped = sm2_wrap(&public, &key(ONE_TIME), b"encryption standard").unwrap();
    assert_eq!(
        hex_string(&wrapped.point),
        "04ebfc718e8d1798620432268e77feb6415e2ede0e073c0f4f640ecd2e149a73\
         e858f9d81e5430a57b36daab8f950a3c64e6ee6a63094d99283aff767e124df0"
    );
    assert_eq!(
        hex_string(&wrapped.masked),
        "21886ca989ca9c7d58087307ca93092d651efa"
    );
    assert_eq!(
        hex_string(&wrapped.digest),
        "59983c18f809e262923c53aec295d30383b54e39d609d160afcb1908d0bd8766"
    );
    assert_eq!(key(PRIVATE).unwrap(&wrapped), Some(*b"encryption standard"));
    assert_eq!(key(ONE_TIME).unwrap(&wrapped), None);
}

#[test]
fn a_private_key_of_one_is_the_generator() {
    let one = format!("{:064x}", 1);
    assert_eq!(hex_string(&key(&one).public_key().unwrap()), GENERATOR);
}

#[test]
fn scalars_out_of_range_and_points_off_the_curve_are_refused() {
    assert!(Sm2PrivateKey::new([0; 32]).is_none());
    assert!(Sm2PrivateKey::new(super::N).is_none());
    let mut off = bytes::<64>(GENERATOR);
    off[63] ^= 1;
    assert!(sm2_wrap(&off, &key(ONE_TIME), &[0; 16]).is_none());
}
