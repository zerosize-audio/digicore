//! What the SDK asks of every synth, and digicore in a studio with others.

// The same sound is the same to the last bit.
#![allow(clippy::float_cmp)]

use digicore_machine::{Inputs, SyncMode, SyncOptions, Transport, WhenStopped};
use zerosize_xmod::conformance::{Conformance, Player, id_list};
use zerosize_xmod::{Address, Clock, Format, Panel, Studio};

use super::*;
use crate::host_tests::Host;

const RATE: f32 = 48_000.0;
/// Frames that the host renders at once.
const BLOCK: usize = 512;

/// A settings page with some of every chance.
fn settings() -> [u8; 256] {
    let mut page = [0u8; 256];
    // Volume, tempo, sample, gate, then the chances of reverse, retrig, jump, gate and tunnel.
    page[..2].copy_from_slice(&2_000u16.to_be_bytes());
    page[2..4].copy_from_slice(&160u16.to_be_bytes());
    page[6..8].copy_from_slice(&1_500u16.to_be_bytes());
    page[8..13].copy_from_slice(&[40, 60, 60, 100, 20]);
    page[14] = 2;
    page[252..].copy_from_slice(&[4, 3, 2, 1]);
    page
}

fn rack() -> Rack {
    let bank = digicore_bank::factory_bank(0).to_blob().unwrap();
    let mut machine = Machine::new(RATE);
    machine.set_bank(&bank).unwrap();
    machine.set_settings(&settings());
    let options = SyncOptions {
        mode: SyncMode::Internal,
        when_stopped: WhenStopped::FreeRun,
        ..SyncOptions::default()
    };
    machine.set_transport(&Transport::default(), options);
    machine.set_inputs(Inputs {
        filter_vol: 0.3,
        ..Inputs::default()
    });
    Rack::new(machine)
}

#[test]
fn conforms() {
    let key = |rack: &mut Rack, key: u8, on: bool| {
        // The pads of the three test keys.
        rack.machine.note(key - 12, if on { 100 } else { 0 });
    };
    Conformance::new(rack, key)
        .length(96_000, 256)
        .ids(include_str!("ids.txt"))
        .check()
        .unwrap_or_else(|problems| panic!("\n{problems}\nThe ids now:\n{}", id_list::<Rack>()));
}

/// The machine alone, as it was called before XMOD.
#[test]
fn without_routes_the_output_is_that_of_the_machine() {
    let (mut plain, mut alone, mut synth) = (rack().machine, rack(), rack());
    let (mut engine, _panel) = Studio::loopback().join::<Rack>(&INFO, None);
    engine.prepare(Format {
        host_rate: f64::from(RATE),
        engine_rate: f64::from(RATE),
        host_buffer: 4096,
        engine_buffer: MAX_CHUNK,
    });
    let clock = Clock {
        song: 0.0,
        playing: false,
        tempo: 120.0,
    };
    let mut want = vec![0.0; 4096];
    let mut got = [(); 4].map(|()| vec![0.0; 4096]);
    for n in [64, 512, 1, 4096, 333].into_iter().cycle().take(200) {
        plain.process(&mut want[..n]);
        let [a, b, c, d] = &mut got;
        alone.play([&mut a[..n], &mut b[..n]]);
        let out = [&mut c[..n], &mut d[..n]];
        engine.render(&mut synth, clock, &[], [0.0; 4], out);
        for got in &got {
            assert_eq!(want[..n], got[..n]);
        }
    }
}

fn in_studio(studio: &Studio) -> Host {
    let plugin = crate::Digicore::default();
    plugin.params.xmod.use_studio(studio.clone());
    let mut host = Host::with(plugin);
    host.events.song = Some(0);
    host
}

fn panel(host: &Host) -> Panel {
    host.plugin.params.xmod.panel().unwrap()
}

fn clock(host: &Host) -> Clock {
    #[allow(clippy::cast_precision_loss)]
    Clock {
        song: host.events.song.unwrap() as f64,
        playing: host.playing,
        tempo: 120.0,
    }
}

const KEY: u8 = 38;

/// Plays a key in block 40, at frame 37, for 40 blocks: through XMOD, or as the host does.
fn play(through_xmod: bool) -> (Vec<f32>, u32, Vec<u8>) {
    let (at, key, channel) = (37, KEY, 0);
    let studio = Studio::loopback();
    let mut host = in_studio(&studio);
    let mut player = Player::new(&studio, f64::from(RATE), BLOCK);
    player.play_on(&panel(&host));
    let (mut out, mut pads) = (vec![], vec![]);
    for block in 0..120 {
        player.panel().tick();
        panel(&host).tick();
        let velocity = match block {
            40 => 100,
            80 => 0,
            _ => 255,
        };
        let on = Note::On {
            frame: at,
            key,
            channel,
            velocity: 100.0 / 127.0,
        };
        let off = Note::Off {
            frame: at,
            key,
            channel,
        };
        let note = if velocity == 0 { off } else { on };
        let notes: &[Note] = if velocity == 255 || !through_xmod {
            &[]
        } else {
            &[note]
        };
        player.render(clock(&host), BLOCK, notes);
        if velocity != 255 && !through_xmod {
            host.note(at, key, velocity);
        }
        out.extend(host.block(BLOCK).0);
        pads.push(host.plugin.snapshot.pads);
    }
    (out, host.events.latency.unwrap_or(host.latency), pads)
}

#[test]
fn a_note_that_came_through_xmod_plays_like_one_from_the_host() {
    let machine = Machine::new(RATE).latency_samples();
    let (played, latency, pads) = play(true);
    assert!(latency > machine, "the host is told of the wait");
    assert!(pads.contains(&0b10), "the pad goes down");
    assert_eq!(pads.last(), Some(&0), "and up");
    let (expected, same, _) = play(false);
    assert_eq!(latency, same);
    assert!(played.iter().any(|x| x.abs() > 0.05));
    let first = |a: &[f32], b: &[f32]| a.iter().zip(b).position(|(a, b)| a != b);
    assert_eq!(first(&played, &expected), None);
}

fn port(panel: &Panel, port: &str) -> Address {
    Address {
        instance: panel.id(),
        port: port.to_owned(),
    }
}

/// Blocks in which both synths look around.
fn run(hosts: &mut [Host], blocks: usize) -> Vec<Vec<f32>> {
    let mut out = vec![vec![]; hosts.len()];
    for _ in 0..blocks {
        for (host, out) in hosts.iter_mut().zip(&mut out) {
            panel(host).tick();
            out.extend(host.block(BLOCK).0);
        }
    }
    out
}

fn play_or_stop(hosts: &mut [Host], playing: bool) {
    for host in hosts {
        host.playing = playing;
    }
}

fn differ(a: &[f32], b: &[f32]) -> bool {
    a.iter().zip(b).any(|(a, b)| a != b)
}

/// The host hears of the wait when a route comes, and when it goes.
#[test]
fn the_wait_is_reported_only_while_another_synth_moves_this_one() {
    let studio = Studio::loopback();
    let mut hosts = [in_studio(&studio), in_studio(&studio)];
    let machine = hosts[0].latency;
    run(&mut hosts, 20);
    assert_eq!(hosts[0].events.latency, None, "nothing to report");
    let [here, there] = [&hosts[0], &hosts[1]].map(panel);
    let (from, to) = (port(&there, "loop_position"), port(&here, "filter"));
    let route = here.connect(from, to, -1.0).unwrap();
    let out = run(&mut hosts, 100);
    let latency = hosts[0].events.latency.unwrap();
    assert!(latency > machine);
    assert_eq!(hosts[1].events.latency, None, "it only sends");
    assert!(differ(&out[0], &out[1]), "the filter moves");
    here.remove(route);
    run(&mut hosts, 20);
    assert_eq!(hosts[0].events.latency, Some(latency), "not while it plays");
    play_or_stop(&mut hosts, false);
    run(&mut hosts, 100);
    assert_eq!(hosts[0].events.latency, Some(machine));
}

/// What waits for another synth is the same music, only later.
#[test]
fn a_song_that_waits_starts_later_and_loses_nothing() {
    let studio = Studio::loopback();
    let mut hosts = [in_studio(&studio), in_studio(&studio)];
    let [here, there] = [&hosts[0], &hosts[1]].map(panel);
    // A route of no depth: it only makes the synth wait.
    let (from, to) = (port(&there, "slice_now"), port(&here, "filter"));
    here.connect(from, to, 0.0).unwrap();
    play_or_stop(&mut hosts, false);
    run(&mut hosts, 20);
    play_or_stop(&mut hosts, true);
    let out = run(&mut hosts, 200);
    let wait = hosts[0].events.latency.unwrap() - hosts[1].latency;
    let start = |out: &[f32]| out.iter().position(|x| x.abs() > 0.01).unwrap();
    let late = start(&out[0]) - start(&out[1]);
    assert!(late.abs_diff(wait as usize) < 8, "{late}, not {wait}");
    let power = |out: &[f32]| out.iter().map(|x| x * x).sum::<f32>();
    let n = out[0].len() - late;
    let ratio = power(&out[0][late..]) / power(&out[1][..n]);
    assert!((0.95..1.05).contains(&ratio), "{ratio}");
}

/// The sum of the squares of what is left after a sample-to-sample difference, as a share of the whole.
fn brightness(x: &[f32]) -> f32 {
    let steps: f32 = x.windows(2).map(|x| (x[1] - x[0]).powi(2)).sum();
    steps / x.iter().map(|x| x * x).sum::<f32>()
}

/// A route does what its name says: lower is darker and quieter.
#[test]
fn routes_move_what_they_say() {
    let played = |to: &str, depth: f32| {
        let studio = Studio::loopback();
        let mut host = in_studio(&studio);
        let here = panel(&host);
        host.run(0.1);
        // The synth's own first macro is a source that holds still.
        host.set_params(|p| p.macro1 = crate::host_tests::unit("Macro 1", 1.0));
        here.connect(port(&here, "xmod.macro1"), port(&here, to), depth)
            .unwrap();
        here.tick();
        host.run(0.2);
        host.run(1.0)
    };
    let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>();
    let plain = played("filter", 0.0);
    assert!(brightness(&played("filter", -0.6)) < brightness(&plain) / 2.0);
    // The firmware takes steps off every sample, and mutes at the end: then only the converter is left.
    assert!(power(&played("volume", -0.6)) < power(&plain) / 1.2);
    assert!(power(&played("volume", -1.0)) < power(&plain) / 30.0);
    assert!(power(&played("output", -0.5)) < power(&plain) / 3.0);
    assert!(power(&played("filter_vol", -0.4)) < power(&plain) / 1.5);
    assert!(power(&played("gate_length", -0.9)) < power(&plain) / 1.5);
}

/// The head moves half as fast an octave below.
#[test]
fn speed_is_in_semitones() {
    struct Bay(Offsets, Vec<f32>);
    impl Patchbay for Bay {
        fn offsets(&self, _: usize) -> Option<Offsets> {
            Some(self.0)
        }
        fn hear(&mut self, _: usize, _: bool, signals: impl Fn() -> Signals) {
            self.1.push(signals().position);
        }
    }
    let speed = |semitones: f32| {
        let mut offsets = Offsets::default();
        ports::plug(&mut offsets, Dest::Speed, semitones);
        let mut bay = Bay(offsets, vec![]);
        let mut machine = Machine::new(RATE);
        let bank = digicore_bank::factory_bank(0).to_blob().unwrap();
        machine.set_bank(&bank).unwrap();
        let options = SyncOptions {
            mode: SyncMode::Internal,
            when_stopped: WhenStopped::FreeRun,
            ..SyncOptions::default()
        };
        machine.set_transport(&Transport::default(), options);
        machine.process_with(&mut vec![0.0; 24_000], &mut |_| (), &mut bay);
        // The usual step, without the jumps to a new slice.
        let steps = bay.1.windows(64).step_by(64).map(|w| w[63] - w[0]);
        let mut steps: Vec<f32> = steps.filter(|x| *x > 0.0).collect();
        steps.sort_by(f32::total_cmp);
        steps[steps.len() / 2]
    };
    let normal = speed(0.0);
    for (semitones, ratio) in [(-12.0, 0.5), (-24.0, 0.25), (7.0, 1.498), (12.0, 2.0)] {
        let got = speed(semitones) / normal;
        assert!((got / ratio - 1.0).abs() < 0.05, "{semitones}: {got}");
    }
}

/// Every slice that starts is heard, and ends, also when the song stops.
#[test]
fn slices_are_notes_and_each_one_ends() {
    let studio = Studio::loopback();
    let mut hosts = [in_studio(&studio), in_studio(&studio)];
    let [here, there] = [&hosts[0], &hosts[1]].map(panel);
    run(&mut hosts, 2);
    there
        .connect(port(&here, "slices"), port(&there, "xmod.notes"), 1.0)
        .unwrap();
    let mut pressed = 0;
    for _ in 0..200 {
        run(&mut hosts, 1);
        pressed += usize::from(hosts[1].plugin.snapshot.pads != 0);
    }
    assert!(pressed > 100, "{pressed}");
    play_or_stop(&mut hosts, false);
    run(&mut hosts, 40);
    assert_eq!(hosts[1].plugin.snapshot.pads, 0, "no pad hangs");
}

#[test]
fn a_project_remembers_the_place_and_its_routes() {
    use nih_plug::params::persist::PersistentField;
    let studio = Studio::loopback();
    let mut hosts = [in_studio(&studio), in_studio(&studio)];
    run(&mut hosts, 2);
    let [here, there] = [&hosts[0], &hosts[1]].map(panel);
    here.connect(port(&there, "slice_now"), port(&here, "speed"), 7.0)
        .unwrap();
    let saved = hosts[0].plugin.params.xmod.map(Clone::clone);
    let (id, routes) = (here.id(), here.routes());
    assert_eq!(routes.len(), 1);
    drop(here);
    let [first, second] = hosts;
    drop(first);
    // Hosts load a project before they start the plugin, or after it.
    for late in [false, true] {
        let plugin = crate::Digicore::default();
        plugin.params.xmod.use_studio(studio.clone());
        if !late {
            plugin.params.xmod.set(saved.clone());
        }
        let host = Host::with(plugin);
        if late {
            host.plugin.params.xmod.set(saved.clone());
        }
        assert_eq!(panel(&host).id(), id);
        assert_eq!(panel(&host).routes(), routes);
    }
    drop(second);
}

#[test]
fn a_host_that_only_scans_starts_nothing() {
    use nih_plug::params::persist::PersistentField;
    let plugin = crate::Digicore::default();
    assert!(plugin.params.xmod.panel().is_none());
    assert_eq!(plugin.params.xmod.map(Clone::clone), "");
}

#[test]
fn notes_are_dropped_with_the_rest_of_the_input_at_a_reset() {
    use nih_plug::prelude::Plugin;
    let mut host = in_studio(&Studio::loopback());
    host.note(5, KEY, 100);
    host.block(BLOCK);
    assert_eq!(host.plugin.snapshot.pads, 0b10);
    host.plugin.reset();
    host.block(BLOCK);
    assert_eq!(host.plugin.snapshot.pads, 0);
}
