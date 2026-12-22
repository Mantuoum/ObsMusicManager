//! Manual check: plays a 2-second 440 Hz sine to the VB-Audio cable render
//! endpoint through the real audio module, prints the device and events, and
//! exits. Run with `cargo run --example audio_tone`.
//!
//! Nothing plays to the default speakers unless the machine has no cable (in
//! which case the example exits instead of playing anywhere else).

use std::time::{Duration, Instant};

use crossbeam_channel::bounded;
use obs_music_manager::audio::{self, AudioCommand, AudioEvent, StreamMsg};

fn main() {
    let Some(device) = audio::find_cable_render_device() else {
        eprintln!("No cable render device found (is VB-Audio Virtual Cable installed?)");
        std::process::exit(1);
    };
    println!("Cable render endpoint: {} [{}]", device.name, device.id);

    let handle = audio::spawn();
    handle.send(AudioCommand::SetDevice(Some(device.id.clone())));
    handle.send(AudioCommand::SetVolume(0.5));

    // Decoder stand-in: streams 48 kHz stereo f32 chunks through a bounded
    // channel (back-pressure like the real source thread), then sends End.
    let (tx, rx) = bounded::<StreamMsg>(8);
    let producer = std::thread::spawn(move || {
        let rate = audio::SAMPLE_RATE as f32;
        let total_frames = audio::SAMPLE_RATE as usize * 2; // 2 seconds
        let mut written = 0usize;
        let mut phase = 0.0f32;
        while written < total_frames {
            let frames = (total_frames - written).min(audio::CHUNK_FRAMES);
            let mut samples = Vec::with_capacity(frames * audio::CHANNELS);
            for _ in 0..frames {
                let value = (phase * std::f32::consts::TAU).sin() * 0.6;
                phase = (phase + 440.0 / rate).fract();
                samples.push(value);
                samples.push(value);
            }
            if tx.send(StreamMsg::Chunk { samples }).is_err() {
                return;
            }
            written += frames;
        }
        let _ = tx.send(StreamMsg::End);
    });
    handle.send(AudioCommand::Play { rx });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ended = false;
    while Instant::now() < deadline && !ended {
        match handle.events.recv_timeout(Duration::from_millis(100)) {
            Ok(AudioEvent::DeviceStarted { name }) => println!("Device started: {name}"),
            Ok(AudioEvent::DeviceError { message, .. }) => {
                eprintln!("Device error: {message}");
                break;
            }
            Ok(AudioEvent::TrackEnded { .. }) => {
                println!("TrackEnded at {} ms", handle.position_ms());
                ended = true;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !ended {
        eprintln!("Timed out waiting for TrackEnded");
    }

    let _ = producer.join();
    handle.send(AudioCommand::Shutdown);
    std::thread::sleep(Duration::from_millis(150));
}
