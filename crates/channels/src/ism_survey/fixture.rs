use super::*;
use crate::builtin::fixtures::{Fixture, Positive, reads};
use sdrmm_decoder::input_rate;
use sdrmm_decoder_test_support::scene::Scene;
use sdrmm_wire::ChannelParams;

const WIFI_6_HZ: f64 = 2_437e6;
const SECONDS: f64 = 1.01;

pub(crate) fn ism_survey_decoder() -> Positive {
    reads(&[r#""kind":"wifi""#]).hearing(signal)
}

fn signal() -> Fixture {
    let params =
        ChannelParams::new("ism_survey", &IsmSurveyParams::default()).expect("ism_survey settings");
    let rate = input_rate(&params);
    let frame = sdrmm_modem::wifi::transmit::filler_frame(300);
    let mut scene = Scene::new(rate, 0.01);
    scene.every(0.01, SECONDS, 0.0, 0.1, &frame);
    Fixture::new(params, scene.render(SECONDS)).tuned(WIFI_6_HZ)
}
