use sdrmm_dsp::PowerAverage;

use super::*;

/// Transforms on the CPU what a [`Batch`] does on the GPU, for a stream with no adapter.
struct CpuBatch {
    size: usize,
    chunk: usize,
    analyzer: sdrmm_dsp::SpectrumAnalyzer,
    average: PowerAverage,
}

impl Backend for CpuBatch {
    fn size(&self) -> usize {
        self.size
    }

    fn capacity(&self) -> usize {
        self.size * self.chunk
    }

    fn fitting(&self, hop: usize) -> usize {
        ((self.capacity() - self.size) / hop.max(1) + 1).min(self.chunk)
    }

    fn add(&mut self, samples: &[Complex<f32>], hop: usize, count: usize) -> Result<(), String> {
        for start in (0..count).map(|transform| transform * hop) {
            let window = samples
                .get(start..start + self.size)
                .ok_or_else(|| format!("{} samples cannot fill {count}", samples.len()))?;
            self.analyzer.accumulate(window, &mut self.average);
        }
        Ok(())
    }

    fn take_db(&mut self, _averaged: u32, out: &mut [f32]) -> Result<(), String> {
        self.average.take_db(out);
        Ok(())
    }

    fn clear(&mut self) {
        self.average.reset();
    }
}

impl Stream {
    /// A stream that needs no adapter: its worker transforms `transforms` windows of `size` a
    /// batch on the CPU.
    pub(crate) fn on_cpu_for_tests(size: usize, transforms: usize) -> Result<Self, String> {
        let batch = CpuBatch {
            size,
            chunk: transforms,
            analyzer: crate::spectrum::cpu_analyzer(size),
            average: PowerAverage::new(size),
        };
        Self::over(batch, MAX_RING_BATCHES)
    }

    pub(crate) const fn thread(&self) -> &Supervised {
        &self.worker
    }
}

fn filed() -> u64 {
    supervise::helper_faults()
        .iter()
        .find(|fault| fault.thread == "sdrmm-gpu-spectrum")
        .map_or(0, |fault| fault.panics)
}

#[test]
fn a_worker_that_panics_fails_the_stream_with_what_it_said_and_is_filed() {
    let mut stream = Stream::on_cpu_for_tests(1_024, 3).expect("stream");
    let mut publish = |_: SpectrumFrame, _: &[f32]| {};
    stream.idle(&mut publish).expect("a running worker");
    let before = filed();
    stream.thread().inject_panic();
    let deadline = Instant::now() + Duration::from_secs(10);
    let said = loop {
        match stream.idle(&mut publish) {
            Err(said) => break said,
            Ok(()) => assert!(Instant::now() < deadline, "the stream outlived its worker"),
        }
        thread::yield_now();
    };
    assert!(said.contains("sdrmm-gpu-spectrum panicked"), "{said}");
    assert!(filed() > before, "{:?}", supervise::helper_faults());
    let tuning = Tuning {
        center_hz: 100e6,
        span_hz: 2_400_000.0,
    };
    let cadence = Cadence {
        hop: 512,
        averages: 2,
    };
    let pushed = stream.push(
        &[Complex::new(0.5, 0.0); 2_048],
        0,
        tuning,
        cadence,
        &mut publish,
    );
    assert_eq!(pushed, Err(said), "a dead stream took samples");
}
