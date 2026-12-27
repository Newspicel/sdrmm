//! ACARS blocks and the application messages inside them.

pub mod adsc;
pub mod agm_uplink;
pub mod airline5z;
mod app;
pub mod arinc622;
pub mod arinc702;
pub mod assembler;
pub mod block;
pub mod cfb;
mod codec;
pub mod fans_text;
pub mod fpn;
pub mod gate;
#[cfg(test)]
mod layout_equivalence;
pub mod loadsheet;
pub mod maintenance;
pub mod media_adv;
mod message;
pub mod met;
pub mod miam;
pub mod military;
pub mod min;
pub mod ohma;
pub mod oooi;
pub mod position;
pub mod qseries;
#[cfg(test)]
mod real_messages;
pub mod reasm;
#[cfg(test)]
mod report_fixtures;
mod scan;
pub mod short_ops;
pub mod sublabel;
pub mod wxobs;
#[cfg(test)]
mod xng_equivalence;
#[cfg(test)]
mod xng_fixtures;

#[cfg(test)]
pub use app::summary;
pub use app::{AcarsApp, AppDecode, decode, structured_app};
pub use message::AcarsCore;
