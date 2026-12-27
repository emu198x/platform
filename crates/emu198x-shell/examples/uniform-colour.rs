//! Compare heap requests with zero and N scans under an external allocator profiler.
use emu198x_shell::{CapturedFrame, MachineTime, PixelFormat};
use std::hint::black_box;

fn main() {
    let mut args = std::env::args().skip(1);
    let (width, height, format, palette, stride) = match args.next().as_deref() {
        Some("bbc") => (640, 512, PixelFormat::Rgba8888, None, 4),
        Some("nes") => (256, 240, PixelFormat::Rgba8888, None, 4),
        Some("spectrum") => (352, 296, PixelFormat::Indexed8, Some(vec![0; 16]), 1),
        _ => panic!("expected bbc, nes or spectrum"),
    };
    let scans: usize = args.next().expect("scan count").parse().expect("integer");
    let frame = CapturedFrame {
        timestamp: MachineTime::new(0),
        signal: None,
        format,
        width,
        height,
        palette,
        pixels: vec![0; (width * height * stride) as usize],
    };
    for _ in 0..scans {
        assert_eq!(
            black_box(&frame).uniform_colour().expect("valid frame"),
            Some(0)
        );
    }
}
