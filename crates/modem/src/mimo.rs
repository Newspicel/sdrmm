//! MIMO: several streams on several antennas at once. What tells the streams apart, what
//! separates them again, and what a channel matrix says about the link it describes.

pub mod alamouti;
mod channel;
mod detect;
pub mod link;
mod matrix;
mod pilots;

pub use channel::{Svd, SvdSolver, waterfill};
pub use detect::{Equalizer, maximum_likelihood};
pub use matrix::{MAX_DIM, Mat};
pub use pilots::{cover, estimate};
