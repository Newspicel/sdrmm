use std::ptr::{self, NonNull};

use ffmpeg_the_third::{
    self as av, ChannelLayout, ffi, frame,
    util::format::{Sample, sample::Type},
};
use sdrmm_decoder::AUDIO_RATE;

/// Turns decoded audio into interleaved stereo at the audio rate. `ffmpeg-the-third`'s own
/// context leaks when libswresample refuses the layout, and panics on one it cannot name.
pub struct Resampler(NonNull<ffi::SwrContext>);

impl Resampler {
    pub fn new(source: &frame::Audio) -> Result<Self, String> {
        let layout = source.ch_layout();
        if layout.mask().is_none() {
            return Err("Unsupported broadcast audio layout".to_owned());
        }
        let mut context = ptr::null_mut();
        let allocated = unsafe {
            ffi::swr_alloc_set_opts2(
                &raw mut context,
                ChannelLayout::STEREO.as_ptr().cast_mut(),
                Sample::F32(Type::Packed).into(),
                AUDIO_RATE as i32,
                layout.as_ptr().cast_mut(),
                source.format().into(),
                source.rate() as i32,
                0,
                ptr::null_mut(),
            )
        };
        let resampler = Self(NonNull::new(context).ok_or("Audio resampler allocation failed")?);
        checked(allocated)?;
        checked(unsafe { ffi::swr_init(resampler.0.as_ptr()) })?;
        Ok(resampler)
    }

    pub fn run(
        &mut self,
        source: &frame::Audio,
        converted: &mut frame::Audio,
    ) -> Result<(), String> {
        checked(unsafe {
            ffi::swr_convert_frame(self.0.as_ptr(), converted.as_mut_ptr(), source.as_ptr())
        })
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        let mut context = self.0.as_ptr();
        unsafe { ffi::swr_free(&raw mut context) };
    }
}

fn checked(code: i32) -> Result<(), String> {
    if code < 0 {
        return Err(av::Error::from(code).to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ffmpeg_the_third::ChannelLayoutMask;

    use super::*;

    fn source(layout: ChannelLayoutMask) -> frame::Audio {
        let mut source = frame::Audio::new(Sample::F32(Type::Planar), 1024, layout);
        source.set_rate(48_000);
        source
    }

    #[test]
    fn a_layout_it_cannot_mix_is_refused() {
        let behind = ChannelLayoutMask::BACK_LEFT | ChannelLayoutMask::BACK_RIGHT;
        assert!(Resampler::new(&source(behind)).is_err());
        let mut unnamed = source(ChannelLayoutMask::STEREO);
        unnamed.set_ch_layout(ChannelLayout::unspecified(2));
        assert!(Resampler::new(&unnamed).is_err());
        assert!(Resampler::new(&source(ChannelLayoutMask::_5POINT1)).is_ok());
    }
}
