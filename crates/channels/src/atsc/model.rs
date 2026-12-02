use serde::{Deserialize, Serialize};

use sdrmm_wire::labelled;

/// ATSC 1.0's symbol rate, at which its receiver takes samples.
pub const VSB_RATE: f64 = super::vsb::INPUT_RATE;
/// ATSC 3.0's post-bootstrap sample rate in a 6 MHz channel, (16 + 2) × 0.384 MHz.
pub const OFDM_RATE: f64 = 6_912_000.0;
pub const CHANNEL_HZ: f64 = 6_000_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtscStandard {
    #[default]
    Atsc1,
    Atsc3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtscParams {
    #[serde(default)]
    pub standard: AtscStandard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plp: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<u16>,
}

impl AtscParams {
    pub const fn sample_rate_hz(self) -> f64 {
        match self.standard {
            AtscStandard::Atsc1 => VSB_RATE,
            AtscStandard::Atsc3 => OFDM_RATE,
        }
    }
}

labelled! {
    AtscStandard { Atsc1 => "ATSC 1.0", Atsc3 => "ATSC 3.0" }
}

impl sdrmm_wire::DecoderSettings for AtscParams {
    const TYPE_ID: &'static str = "atsc";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_standard_takes_its_own_clock() {
        let three: AtscParams = serde_json::from_str(r#"{"standard":"atsc3","plp":1}"#).unwrap();
        assert_eq!(three.sample_rate_hz(), OFDM_RATE);
        assert_eq!(three.plp, Some(1));
        let default: AtscParams = serde_json::from_str("{}").unwrap();
        assert_eq!(default.standard, AtscStandard::Atsc1);
        assert!((default.sample_rate_hz() - 10_762_237.762).abs() < 1e-3);
        assert!(serde_json::from_str::<AtscParams>(r#"{"plp":64}"#).is_ok());
        assert!(serde_json::from_str::<AtscParams>(r#"{"plp":256}"#).is_err());
    }
}
