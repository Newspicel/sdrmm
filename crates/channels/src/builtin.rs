//! The decoders and encoders this crate compiles in.

use std::sync::Arc;

use sdrmm_decoder::{Decoder, Encoder};

/// Installs [`decoders`] and [`encoders`] as the build's built-ins, once.
pub fn install() {
    sdrmm_decoder::install(decoders, encoders);
}

/// Lists each decoder once: [`decoders`] opens them, and under test each one's positive fixture
/// from its own `fixture` module runs as a test of its own, clean and damaged.
macro_rules! built_in {
    ($($module:ident::$constructor:ident),* $(,)?) => {
        /// Every decoder compiled in, in the order the palette lists them; the first is what a
        /// new channel starts as.
        pub fn decoders() -> Vec<Arc<dyn Decoder>> {
            vec![$(Arc::new(crate::$module::$constructor())),*]
        }

        /// Every decoder's positive fixture, by type.
        #[cfg(test)]
        fn positives() -> Vec<(String, fixtures::Positive)> {
            vec![$((
                Decoder::descriptor(&crate::$module::$constructor()).type_id.clone(),
                crate::$module::fixture::$constructor(),
            )),*]
        }

        /// Each decoder books as rejected what damage to its fixture costs it.
        #[cfg(test)]
        mod damage {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::books_its_losses(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder that draws pictures draws its live view only for a viewer.
        #[cfg(test)]
        mod pictures {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::draws_only_for_a_viewer(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder hands out what a retune cuts short.
        #[cfg(test)]
        mod retune {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::hands_out_what_a_retune_cuts(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder that keeps its state over a retune reads its fixture after one as a
        /// fresh channel does.
        #[cfg(test)]
        mod keeps {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::starts_over_on_a_retune(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder reading its fixture allocates only for what it hands out.
        #[cfg(test)]
        mod finds {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::finds_without_growing(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder's default channel reserves no more than its fixture allows as it opens.
        #[cfg(test)]
        mod reserves {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::reserves_within_its_bound(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }

        /// Each decoder emits what it declares and reads what it must from its fixture.
        #[cfg(test)]
        mod positive {
            $(
                #[test]
                fn $constructor() {
                    super::fixtures::check(
                        &crate::$module::$constructor(),
                        &crate::$module::fixture::$constructor(),
                    );
                }
            )*
        }
    };
}

built_in! {
    nfm::nfm_decoder,
    selcall::selcall_decoder,
    dtmf::dtmf_decoder,
    mdc1200::mdc1200_decoder,
    fleetsync::fleetsync_decoder,
    am::am_decoder,
    ssb::ssb_decoder,
    wfm::wfm_decoder,
    pocsag::pocsag_decoder,
    flex::flex_decoder,
    ermes::ermes_decoder,
    eot::eot_decoder,
    sarsat::sarsat_decoder,
    tetrapol::tetrapol_decoder,
    adsb::adsb_decoder,
    uat::uat_decoder,
    ais::ais_decoder,
    aprs::aprs_decoder,
    bss::bss_decoder,
    rtty::rtty_decoder,
    morse::morse_decoder,
    cw_skimmer::cw_skimmer_decoder,
    navtex::navtex_decoder,
    acars::acars_decoder,
    atv::atv_decoder,
    sstv::sstv_decoder,
    dab::dab_decoder,
    dvbt::dvbt_decoder,
    atsc::atsc_decoder,
    datv::datv_decoder,
    drm::drm_decoder,
    hd_radio::hd_radio_decoder,
    dmr::dmr_decoder,
    dstar::dstar_decoder,
    ysf::ysf_decoder,
    nxdn::nxdn_decoder,
    p25::p25_decoder,
    p25::p25p2_decoder,
    edacs::edacs_decoder,
    ltr::ltr_decoder,
    dpmr::dpmr_decoder,
    m17::m17_decoder,
    tetra::tetra_decoder,
    mpt1327::mpt1327_decoder,
    freedv::freedv_decoder,
    weak_signal::ft8_decoder,
    weak_signal::ft4_decoder,
    psk::psk_decoder,
    weak_signal::wspr_decoder,
    weak_signal::msk144_decoder,
    weak_signal::q65_decoder,
    weak_signal::jt65_decoder,
    weak_signal::jt9_decoder,
    weak_signal::js8_decoder,
    weak_signal::fst4_decoder,
    weak_signal::fst4w_decoder,
    ident::ident_decoder,
    radio_clock::radio_clock_decoder,
    gnss::gnss_decoder,
    vor::vor_decoder,
    ils::ils_decoder,
    dsc::dsc_decoder,
    inmarsat_stdc::inmarsat_stdc_decoder,
    inmarsat_aero::inmarsat_aero_decoder,
    vdl2::vdl2_decoder,
    hfdl::hfdl_decoder,
    iridium::iridium_decoder,
    dect::dect_decoder,
    gsm::gsm_decoder,
    apt::apt_decoder,
    lrpt::lrpt_decoder,
    wenet::wenet_decoder,
    hrpt::hrpt_decoder,
    goes_hrit::goes_hrit_decoder,
    gk2a_lrit::gk2a_lrit_decoder,
    wefax::wefax_decoder,
    same::same_decoder,
    radiosonde::radiosonde_decoder,
    horus::horus_decoder,
    lora::lora_decoder,
    remote_id::remote_id_decoder,
    ble::ble_decoder,
    wifi::wifi_occupancy_decoder,
    ism_survey::ism_survey_decoder,
    ism::ism_decoder,
    wmbus::wmbus_decoder,
    noise_figure::noise_figure_decoder,
    per::per_decoder,
    sid::sid_decoder,
    stanag::stanag_decoder,
}

/// Every encoder compiled in, in the order the palette lists them.
pub fn encoders() -> Vec<Arc<dyn Encoder>> {
    vec![
        Arc::new(crate::nfm::nfm_encoder()),
        Arc::new(crate::am::am_encoder()),
        Arc::new(crate::wfm::wfm_encoder()),
        Arc::new(crate::ssb::ssb_encoder()),
        Arc::new(crate::dmr::dmr_encoder()),
        Arc::new(crate::dmr::dmr_data_encoder()),
        Arc::new(crate::aprs::aprs_encoder()),
        Arc::new(crate::rtty::rtty_encoder()),
        Arc::new(crate::psk::psk_encoder()),
        Arc::new(crate::morse::cw_encoder()),
        Arc::new(crate::weak_signal::ft8_encoder()),
        Arc::new(crate::weak_signal::ft4_encoder()),
        Arc::new(crate::ism::ism_encoder()),
        Arc::new(crate::waveform::waveform_encoder()),
        Arc::new(crate::mimo_link::mimo_link_encoder()),
    ]
}

/// Every unit test runs against the built-in decoders, installed once before main.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn install_for_tests() {
    install();
}

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod kinds_tests;
#[cfg(test)]
mod signals_tests;
#[cfg(test)]
mod tests;
