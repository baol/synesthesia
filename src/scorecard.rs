//! How accurate the readings are, counted: every scenario with a known answer,
//! played under different conditions (tempo, key, level, a noise floor, heavy
//! limiting, a stereo mix), and each expectation scored as met or not.
//!
//! Two kinds of expectation:
//! - **moments** (entrance, everyone in, exit, release, breaking loose): where
//!   one must fire is a hit or a miss; one firing where nothing happens is a
//!   false alarm. Some places are left open (a chorus falling back to a verse
//!   may or may not read as an exit).
//! - **readings** (energy, tension…): an order between sections ("the chorus
//!   reads higher than the verse by this much"), true or false.
//!
//! `cargo test --release scorecard -- --nocapture` prints the card; the test
//! fails when a score falls under its floor.

use crate::analysis::{Analyzer, HOP};
use crate::scenarios::{self, Scenario, SAMPLE_RATE};

/// The moments, in the order of [`Frame::moments`].
pub const MOMENTS: [&str; 5] = ["entrance", "everyone in", "exit", "release", "loose"];

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub energy: f32,
    pub tension: f32,
    pub moments: [f32; 5],
    pub heaviness: f32,
    pub mosh: f32,
    pub solo: f32,
    pub fullness: f32,
    pub tempo: f32,
    pub pulse: f32,
    /// Beat, bass, body, top, lead.
    pub layers: [f32; 5],
    pub loudness: f32,
    pub drive: f32,
    /// Centre and middle against the mix (dB), the energy scale.
    pub front: [f32; 3],
    pub flatness: f32,
}

/// One way of playing a scenario.
#[derive(Clone, Copy, Debug)]
pub struct Take {
    pub name: &'static str,
    /// Tempo, times this.
    pub tempo: f32,
    pub semitones: i32,
    pub gain_db: f32,
    /// A noise floor at this level (dBFS), if any.
    pub noise_db: Option<f32>,
    /// Driven this hard into a limiter (1 = not at all).
    pub limit: f32,
    /// Mixed in stereo: drums, bass and lead in the centre, keys to the left, hats to the right.
    pub stereo: bool,
}

const PLAIN: Take = Take { name: "plain", tempo: 1.0, semitones: 0, gain_db: 0.0, noise_db: None, limit: 1.0, stereo: false };

pub const TAKES: [Take; 14] = [
    PLAIN,
    Take { name: "slow", tempo: 0.75, ..PLAIN },
    Take { name: "fast", tempo: 1.25, ..PLAIN },
    Take { name: "faster", tempo: 1.45, ..PLAIN },
    Take { name: "up 3", semitones: 3, ..PLAIN },
    Take { name: "down 4", semitones: -4, ..PLAIN },
    Take { name: "-8 dB", gain_db: -8.0, ..PLAIN },
    Take { name: "noisy", noise_db: Some(-55.0), ..PLAIN },
    Take { name: "limited", limit: 4.0, ..PLAIN },
    Take { name: "stereo", stereo: true, ..PLAIN },
    Take { name: "st slow", stereo: true, tempo: 0.75, ..PLAIN },
    Take { name: "st fast", stereo: true, tempo: 1.25, ..PLAIN },
    Take { name: "st up 3", stereo: true, semitones: 3, ..PLAIN },
    Take { name: "st limit", stereo: true, limit: 4.0, ..PLAIN },
];

/// Not scored: a recording 18 dB quieter. By design a quiet recording reads
/// quiet (the ear's reference comes down by 0.03 dB a second), so less is
/// found in it; the card prints how much less.
pub const QUIET: Take = Take { name: "-18 dB", gain_db: -18.0, ..PLAIN };

/// The scenario with only some of its instruments.
fn only(s: &Scenario, keep: impl Fn(&mut scenarios::Section)) -> Vec<f32> {
    let mut s = s.clone();
    s.sections.iter_mut().for_each(keep);
    s.render()
}

/// Interleaved stereo.
fn render(s: &Scenario, take: &Take) -> Vec<f32> {
    let mut s = s.clone().transposed(take.semitones);
    s.bpm *= take.tempo;
    let (mut l, mut r);
    if take.stereo {
        let lead = only(&s, |x| {
            (x.kick, x.hat, x.snare, x.roll, x.riser, x.bass, x.overtones, x.wall) = (false, false, false, false, false, None, 0, false);
        });
        let keys = only(&s, |x| {
            (x.kick, x.hat, x.snare, x.roll, x.riser, x.bass, x.melody, x.voice, x.solo) = (false, false, false, false, false, None, false, false, false);
        });
        let rhythm = only(&s, |x| {
            (x.hat, x.riser, x.overtones, x.melody, x.voice, x.solo, x.wall) = (false, false, 0, false, false, false, false);
        });
        let tops = only(&s, |x| {
            (x.kick, x.snare, x.roll, x.bass, x.overtones, x.melody, x.voice, x.solo, x.wall) = (false, false, false, None, 0, false, false, false, false);
        });
        l = vec![0.0; lead.len()];
        r = vec![0.0; lead.len()];
        for i in 0..lead.len() {
            l[i] = rhythm[i] + lead[i] + keys[i] + 0.3 * tops[i];
            r[i] = rhythm[i] + lead[i] + 0.3 * keys[i] + tops[i];
        }
    } else {
        l = s.render();
        r = l.clone();
    }
    let gain = 10f32.powf(take.gain_db / 20.0);
    let noise = take.noise_db.map_or(0.0, |db| 10f32.powf(db / 20.0) * 3f32.sqrt());
    let mut seed = 99u32;
    let mut out = Vec::with_capacity(2 * l.len());
    for (a, b) in l.into_iter().zip(r) {
        for x in [a, b] {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * noise;
            let x = if take.limit > 1.0 { (x * take.limit).tanh() * 0.9 } else { x };
            out.push(x * gain + hiss);
        }
    }
    out
}

/// A scenario played one way: its frames, and where its sections start.
pub struct Played {
    pub frames: Vec<Frame>,
    pub dt: f32,
    /// Runs of sections with the same label: (label, start, end) in seconds.
    pub spans: Vec<(String, f32, f32)>,
    pub stereo: bool,
}

/// Interleaved stereo through the analyser.
pub fn frames_of(samples: &[f32], rate: f32) -> Vec<Frame> {
    let mut a = Analyzer::new(rate);
    let mut frames = Vec::new();
    for chunk in samples.chunks(2 * HOP) {
        a.push_stereo(chunk, |f, raw| {
            frames.push(Frame {
                energy: f.energy,
                tension: f.tension,
                moments: [f.entrance, f.everyone_in, f.exit, f.release, f.loose],
                heaviness: f.heaviness,
                mosh: f.mosh,
                solo: f.solo,
                fullness: f.fullness,
                tempo: f.tempo,
                pulse: f.pulse_clarity,
                layers: raw.layers,
                loudness: f.loudness,
                drive: f.drive,
                front: raw.front,
                flatness: raw.flatness,
            })
        });
    }
    frames
}

pub fn play(s: &Scenario, take: &Take) -> Played {
    let frames = frames_of(&render(s, take), SAMPLE_RATE);
    let mut timed = s.clone();
    timed.bpm *= take.tempo;
    let labels = timed.labels();
    let mut spans: Vec<(String, f32, f32)> = Vec::new();
    for (i, (t, l)) in labels.iter().enumerate() {
        let end = labels.get(i + 1).map_or(timed.seconds(), |n| n.0);
        match spans.last_mut() {
            Some(last) if last.0 == *l => last.2 = end,
            _ => spans.push((l.clone(), *t, end)),
        }
    }
    Played { frames, dt: HOP as f32 / SAMPLE_RATE, spans, stereo: take.stereo }
}

/// A recording, played as it is.
pub fn play_file(path: &std::path::Path) -> Option<Played> {
    let (samples, ch, rate) = crate::audio::decode_file(path).ok()?;
    let stereo: Vec<f32> = samples.chunks(ch).flat_map(|c| [c[0], c[if ch > 1 { 1 } else { 0 }]]).collect();
    let frames = frames_of(&stereo, rate as f32);
    let dt = HOP as f32 / rate as f32;
    let end = frames.len() as f32 * dt;
    Some(Played { frames, dt, spans: vec![(String::new(), 0.0, end)], stereo: ch > 1 })
}

impl Played {
    /// When a moment fires (rises through a half), in seconds.
    pub fn fired(&self, moment: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut was = 0.0;
        for (i, f) in self.frames.iter().enumerate() {
            let now = f.moments[moment];
            if now > 0.5 && was <= 0.5 {
                out.push(i as f32 * self.dt);
            }
            was = now;
        }
        out
    }

    /// The mean of a reading over the `nth` run labelled `label`, from `from`
    /// to `to` of its length (0..1).
    pub fn mean(&self, label: &str, nth: usize, (from, to): (f32, f32), get: impl Fn(&Frame) -> f32) -> f32 {
        let (_, start, end) = self.spans.iter().filter(|s| s.0 == label).nth(nth).unwrap_or_else(|| panic!("no section {label} #{nth}"));
        let at = |x: f32| (((start + x * (end - start)) / self.dt) as usize).min(self.frames.len() - 1);
        let (a, b) = (at(from), at(to).max(at(from) + 1));
        self.frames[a..b].iter().map(get).sum::<f32>() / (b - a) as f32
    }

    /// The same, over the later part of the section (the readings need a moment to arrive).
    pub fn settled(&self, label: &str, nth: usize, get: impl Fn(&Frame) -> f32) -> f32 {
        self.mean(label, nth, (0.4, 1.0), get)
    }
}

/// What must hold in a scenario.
pub struct Answer {
    pub scenario: &'static str,
    /// A moment that must fire when each run with this label starts (not the piece's first run).
    pub must: Vec<(&'static str, &'static str)>,
    /// A moment that may fire in runs with this label ("*": anywhere).
    pub may: Vec<(&'static str, &'static str)>,
    /// Orders between readings: a name, and whether it holds.
    pub checks: Vec<(&'static str, Box<dyn Fn(&Played) -> bool + Send + Sync>)>,
    /// Takes that make no sense for it.
    pub skip: &'static [&'static str],
}

fn energy(f: &Frame) -> f32 {
    f.energy
}
fn tension(f: &Frame) -> f32 {
    f.tension
}

fn check(name: &'static str, f: impl Fn(&Played) -> bool + Send + Sync + 'static) -> (&'static str, Box<dyn Fn(&Played) -> bool + Send + Sync>) {
    (name, Box::new(f))
}

pub fn answers() -> Vec<Answer> {
    let mut v = vec![
        Answer {
            scenario: "syn-sections",
            must: vec![("everyone in", "chorus"), ("exit", "breakdown")],
            // A chorus falling back to a verse loses its hats, snare and melody;
            // the chorus after the breakdown may land as breaking loose.
            may: vec![("exit", "verse"), ("loose", "chorus"), ("entrance", "chorus"), ("release", "chorus"), ("release", "breakdown")],
            checks: vec![
                check("chorus above verse", |p| (0..3).all(|n| p.settled("chorus", n, energy) > p.settled("verse", n.min(1), energy) + 0.25)),
                check("verse above breakdown", |p| p.settled("verse", 1, energy) > p.settled("breakdown", 0, energy) + 0.05),
                check("chorus is high", |p| (0..3).all(|n| p.settled("chorus", n, energy) > 0.7)),
                check("breakdown is low", |p| p.settled("breakdown", 0, energy) < 0.3),
                check("nothing breaks loose before the breakdown", |p| p.fired(4).iter().all(|t| *t > p.spans[4].1)),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-layers",
            must: vec![("entrance", "+keys"), ("entrance", "+hats"), ("exit", "kick+bass")],
            // Kick, bass, keys and hats are nearly everyone already.
            may: vec![("everyone in", "+snare+melody"), ("everyone in", "+hats"), ("entrance", "+snare+melody"), ("loose", "+snare+melody")],
            checks: vec![
                check("each layer adds energy", |p| {
                    let e: Vec<f32> = ["kick+bass", "+keys", "+hats", "+snare+melody"].iter().map(|l| p.settled(l, 0, energy)).collect();
                    e.windows(2).all(|w| w[1] > w[0] + 0.03)
                }),
                check("and it falls back at the end", |p| p.settled("kick+bass", 1, energy) < p.settled("+keys", 0, energy)),
                check("kick and bass alone are low", |p| p.settled("kick+bass", 0, energy) < 0.3),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-build-drop",
            must: vec![("loose", "drop"), ("everyone in", "drop"), ("release", "drop")],
            may: vec![("exit", "build"), ("entrance", "build"), ("release", "gap"), ("exit", "gap"), ("entrance", "drop")],
            checks: vec![
                check("tension climbs through the build", |p| p.mean("build", 0, (0.7, 1.0), tension) > p.mean("build", 0, (0.0, 0.3), tension) + 0.1),
                check("the build is tenser than the groove", |p| p.mean("build", 0, (0.7, 1.0), tension) > p.settled("groove", 0, tension) + 0.15),
                check("tension lets go in the drop", |p| p.settled("drop", 0, tension) < p.mean("build", 0, (0.7, 1.0), tension) - 0.15),
                check("the drop is high", |p| p.settled("drop", 0, energy) > 0.7),
                check("the build holds energy back", |p| p.settled("build", 0, energy) < p.settled("drop", 0, energy) - 0.1),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-intro",
            must: vec![("everyone in", "beat")],
            may: vec![("entrance", "beat"), ("release", "beat")],
            checks: vec![
                check("the intro is low, however it swells", |p| p.mean("intro", 0, (0.2, 1.0), energy) < 0.45),
                check("the beat is high", |p| p.settled("beat", 0, energy) > 0.7),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-steady",
            must: vec![],
            may: vec![],
            checks: vec![
                check("energy holds steady", |p| {
                    let e: Vec<f32> = (2..10).map(|i| p.mean("steady", 0, (i as f32 / 10.0, (i + 1) as f32 / 10.0), energy)).collect();
                    e.iter().cloned().fold(f32::MIN, f32::max) - e.iter().cloned().fold(f32::MAX, f32::min) < 0.12
                }),
                check("and high", |p| p.settled("steady", 0, energy) > 0.7),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-fade",
            must: vec![],
            may: vec![("exit", "fade"), ("release", "fade")],
            checks: vec![check("energy falls with the fade", |p| p.mean("fade", 0, (0.8, 1.0), energy) < p.settled("groove", 0, energy) - 0.4)],
            skip: &[],
        },
        Answer {
            scenario: "syn-ending",
            // The next song starts as the first did: a start is not an arrival.
            must: vec![],
            may: vec![("exit", "fade"), ("release", "fade"), ("exit", "silence"), ("entrance", "next"), ("everyone in", "next"), ("release", "silence")],
            checks: vec![
                check("the silence is at rest", |p| p.mean("silence", 0, (0.6, 1.0), energy) < 0.02 && p.mean("silence", 0, (0.6, 1.0), tension) < 0.02 && p.mean("silence", 0, (0.6, 1.0), |f| f.tempo) < 0.02),
                check("the next song is as high as the first", |p| (p.settled("next", 0, energy) - p.settled("song", 0, energy)).abs() < 0.12),
            ],
            skip: &[],
        },
    ];
    // Plain chord progressions: nothing happens in them, and the dominant is tenser than home.
    for (name, home, away) in [
        ("syn-cadence", "I", "V"),
        ("syn-seventh", "I", "V7"),
        ("syn-two-five-one", "I", "V7"),
        ("syn-minor", "i", "V"),
        ("syn-pop-loop", "I", "V"),
        ("syn-band", "I", "V"),
    ] {
        v.push(Answer {
            scenario: name,
            must: vec![],
            // The dominant resolving home is a release, if a small one.
            may: vec![("release", home)],
            checks: vec![check("the dominant is tenser than home", move |p| {
                let n = p.spans.iter().filter(|s| s.0 == away).count();
                let mean = |l: &str| (1..n).map(|i| p.settled(l, i, tension)).sum::<f32>() / (n - 1) as f32;
                mean(away) > mean(home) + 0.08
            })],
            skip: &[],
        });
    }
    v.push(Answer {
        scenario: "syn-pedal",
        must: vec![],
        may: vec![],
        checks: vec![check("tension stays low", |p| p.mean("I", 0, (0.3, 1.0), tension) < 0.3)],
        skip: &[],
    });
    v.extend([
        Answer {
            scenario: "syn-voice-in",
            must: vec![("entrance", "voice")],
            may: vec![("exit", "groove"), ("loose", "voice"), ("everyone in", "voice")],
            checks: vec![
                check("the groove alone is in the middle", |p| (0.2..0.72).contains(&p.settled("groove", 0, energy))),
                check("the voice lifts it", |p| p.settled("voice", 0, energy) > p.settled("groove", 0, energy) + 0.12),
                check("and it falls back after", |p| p.mean("groove", 1, (0.7, 1.0), energy) < p.settled("voice", 0, energy) - 0.08),
                check("a voice is no solo", |p| p.settled("voice", 0, |f| f.solo) < 0.3),
            ],
            // In mono nothing tells a voice from the keys under it: the middle is
            // one sound, and it is full already. Only asked of a stereo mix.
            skip: &["plain", "slow", "fast", "faster", "up 3", "down 4", "-8 dB", "noisy", "limited"],
        },
        Answer {
            scenario: "syn-solo",
            must: vec![],
            may: vec![("entrance", "solo"), ("exit", "groove"), ("everyone in", "solo"), ("loose", "solo")],
            checks: vec![
                check("the runs read as a solo", |p| p.settled("solo", 0, |f| f.solo) > 0.5),
                check("the groove before does not", |p| p.settled("groove", 0, |f| f.solo) < 0.2),
                check("nor the groove after", |p| p.mean("groove", 1, (0.6, 1.0), |f| f.solo) < 0.2),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-heavy",
            must: vec![],
            may: vec![("entrance", "*"), ("exit", "*"), ("everyone in", "*"), ("release", "*"), ("loose", "heavy")],
            checks: vec![
                check("the wall is heavy", |p| p.settled("heavy", 0, |f| f.heaviness) > 0.5),
                check("the clean band before is not", |p| p.settled("clean", 0, |f| f.heaviness) < 0.2),
                check("nor after", |p| p.mean("clean", 1, (0.6, 1.0), |f| f.heaviness) < 0.2),
                check("the wall is high in energy", |p| p.settled("heavy", 0, energy) > 0.7),
            ],
            skip: &[],
        },
        Answer {
            scenario: "syn-piano",
            must: vec![],
            may: vec![("entrance", "*"), ("exit", "*"), ("release", "*")],
            checks: vec![check("loud piano is above soft", |p| p.settled("loud", 1, energy) > p.settled("soft", 1, energy) + 0.05)],
            skip: &[],
        },
        Answer {
            scenario: "syn-two-drops",
            must: vec![("loose", "drop"), ("everyone in", "drop")],
            may: vec![("exit", "build"), ("entrance", "build"), ("entrance", "drop"), ("release", "drop"), ("exit", "calm"), ("release", "calm")],
            checks: vec![
                check("both builds are tense", |p| (0..2).all(|n| p.mean("build", n, (0.6, 1.0), tension) > p.settled("groove", 0, tension) + 0.12)),
                check("both drops are high", |p| (0..2).all(|n| p.settled("drop", n, energy) > 0.7)),
            ],
            skip: &[],
        },
    ]);
    v
}

/// One scenario played one way, scored.
#[derive(Default, Clone, Debug)]
pub struct Score {
    /// Per moment: hits, misses, false alarms.
    pub moments: [[usize; 3]; 5],
    pub checks: (usize, usize),
    pub failed: Vec<String>,
}

/// A moment answers a section's start if it fires from a little before it to this long after.
const EARLY: f32 = 0.7;
const LATE: f32 = 4.0;
/// The piece's own start is an entrance of sorts: nothing counts in its first seconds.
const START: f32 = 5.0;

pub fn score(answer: &Answer, p: &Played) -> Score {
    let mut out = Score::default();
    for (m, moment) in MOMENTS.iter().enumerate() {
        let mut fired = p.fired(m);
        for (i, (label, start, _)) in p.spans.iter().enumerate() {
            if i == 0 || !answer.must.iter().any(|(mo, l)| mo == moment && l == label) {
                continue;
            }
            match fired.iter().position(|t| (start - EARLY..start + LATE).contains(t)) {
                Some(k) => {
                    fired.remove(k);
                    out.moments[m][0] += 1;
                }
                None => {
                    out.moments[m][1] += 1;
                    out.failed.push(format!("no {moment} at {label} ({start:.0} s)"));
                }
            }
        }
        for t in fired {
            let Some((label, ..)) = p.spans.iter().find(|s| (s.1 - EARLY..s.2 - EARLY).contains(&t)) else { continue };
            let open = answer.may.iter().chain(&answer.must).any(|(mo, l)| mo == moment && (l == label || *l == "*"));
            if t > START && !open {
                out.moments[m][2] += 1;
                out.failed.push(format!("{moment} at {t:.0} s ({label})"));
            }
        }
    }
    for (name, holds) in &answer.checks {
        out.checks.1 += 1;
        if holds(p) {
            out.checks.0 += 1;
        } else {
            out.failed.push(format!("not: {name}"));
        }
    }
    out
}

/// A recording's marks, made by ear (`marks/<name>.marks`): (seconds, what).
pub struct Marks {
    pub name: String,
    pub marks: Vec<(f32, String)>,
    /// The kinds of moment of which every one is marked.
    pub complete: Vec<String>,
}

pub fn read_marks(dir: &std::path::Path) -> Vec<Marks> {
    let mut out = Vec::new();
    let Ok(files) = std::fs::read_dir(dir) else { return out };
    let mut paths: Vec<_> = files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "marks")).collect();
    paths.sort();
    for path in paths {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut m = Marks { name: path.file_stem().unwrap().to_string_lossy().into_owned(), marks: Vec::new(), complete: Vec::new() };
        for line in text.lines() {
            if let Some(kinds) = line.strip_prefix("# complete:") {
                m.complete.extend(kinds.split_whitespace().map(String::from));
            } else if let Some((t, what)) = line.split_once(char::is_whitespace) {
                if let Ok(t) = t.parse() {
                    m.marks.push((t, what.trim().to_string()));
                }
            }
        }
        out.push(m);
    }
    out
}

/// A step in energy counts from this ratio; tension building from this much more.
const STEP: f32 = 1.4;
const BUILDS: f32 = 0.08;
/// "same": the level (the median of the 20 s before against the 8 s after,
/// so a passing accent or swell at the mark does not count) stays within
/// this ratio. "small": a step up, but between these ratios.
const SAME: f32 = 1.3;
const SMALL: (f32, f32) = (1.15, 1.7);
/// A marked moment is found if it fires from this long before the mark to
/// this long after (a mark by ear is late by a reaction, or early by knowing the song).
const MARK_EARLY: f32 = 2.0;
const MARK_LATE: f32 = 3.5;

/// Each mark, whether it is met, and what was read there; then the false alarms.
pub fn score_marks(m: &Marks, p: &Played) -> Vec<(bool, String)> {
    let mean = |from: f32, to: f32, get: &dyn Fn(&Frame) -> f32| {
        let at = |t: f32| ((t.max(0.0) / p.dt) as usize).min(p.frames.len() - 1);
        let (a, b) = (at(from), at(to).max(at(from) + 1));
        p.frames[a..b].iter().map(get).sum::<f32>() / (b - a) as f32
    };
    let kind = |what: &str| ["entrance", "everyone", "exit", "release", "loose"].iter().position(|k| *k == what);
    let mut out = Vec::new();
    for (t, what) in &m.marks {
        let (ok, read) = match what.as_str() {
            "rise" | "fall" => {
                let (before, after) = (mean(t - 10.0, t - 1.0, &energy), mean(t + 2.0, t + 10.0, &energy));
                let ratio = after / before.max(0.01);
                (if what == "rise" { ratio >= STEP } else { ratio <= 1.0 / STEP }, format!("energy {before:.2} -> {after:.2} (x{ratio:.2})"))
            }
            "same" => {
                let median = |from: f32, to: f32| {
                    let at = |t: f32| ((t.max(0.0) / p.dt) as usize).min(p.frames.len() - 1);
                    let mut v: Vec<f32> = p.frames[at(from)..at(to).max(at(from) + 1)].iter().map(energy).collect();
                    v.sort_by(|a, b| a.total_cmp(b));
                    v[v.len() / 2]
                };
                let (before, after) = (median(t - 20.0, t - 1.0), median(t + 2.0, t + 10.0));
                let ratio = after / before.max(0.01);
                ((1.0 / SAME..=SAME).contains(&ratio), format!("energy {before:.2} -> {after:.2} (x{ratio:.2})"))
            }
            "small" => {
                let (before, after) = (mean(t - 10.0, t - 1.0, &energy), mean(t + 2.0, t + 10.0, &energy));
                let ratio = after / before.max(0.01);
                (ratio >= SMALL.0 && ratio < SMALL.1, format!("energy {before:.2} -> {after:.2} (x{ratio:.2})"))
            }
            "build" => {
                let (before, after) = (mean(t - 8.0, *t, &tension), mean(t + 2.0, t + 10.0, &tension));
                (after > before + BUILDS, format!("tension {before:.2} -> {after:.2}"))
            }
            other => match kind(other) {
                Some(k) => {
                    let hit = p.fired(k).into_iter().find(|f| (t - MARK_EARLY..t + MARK_LATE).contains(f));
                    (hit.is_some(), hit.map_or("did not fire".into(), |f| format!("fired at {f:.1} s")))
                }
                None => (false, "unknown kind of mark".into()),
            },
        };
        out.push((ok, format!("{:>6.1} s  {:9} {read}", t, what)));
    }
    for what in &m.complete {
        let Some(k) = kind(what) else { continue };
        for f in p.fired(k) {
            if !m.marks.iter().any(|(t, w)| w == what && (t - MARK_EARLY..t + MARK_LATE).contains(&f)) {
                out.push((false, format!("{f:>6.1} s  {what:9} fired where nothing is marked")));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every scenario under every take (`SCEN` and `TAKE` pick one). Prints the card.
    fn card(takes: &[Take]) -> (Score, String) {
        let all = scenarios::all();
        let answers = answers();
        let (scen, take) = (std::env::var("SCEN").ok(), std::env::var("TAKE").ok());
        let jobs: Vec<(&Answer, &Take)> = answers
            .iter()
            .filter(|a| scen.as_deref().map_or(true, |s| a.scenario.contains(s)))
            .flat_map(|a| takes.iter().filter(|t| !a.skip.contains(&t.name) && take.as_deref().map_or(true, |x| x == t.name)).map(move |t| (a, t)))
            .collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let done = std::sync::Mutex::new(vec![None; jobs.len()]);
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((answer, take)) = jobs.get(i) else { break };
                    let s = all.iter().find(|s| s.name == answer.scenario).unwrap_or_else(|| panic!("no scenario {}", answer.scenario));
                    let sc = score(answer, &play(s, take));
                    done.lock().unwrap()[i] = Some(sc);
                });
            }
        });
        let mut total = Score::default();
        let mut text = String::new();
        for ((answer, take), sc) in jobs.iter().zip(done.into_inner().unwrap()) {
            let sc = sc.unwrap();
            for m in 0..5 {
                for k in 0..3 {
                    total.moments[m][k] += sc.moments[m][k];
                }
            }
            total.checks.0 += sc.checks.0;
            total.checks.1 += sc.checks.1;
            if !sc.failed.is_empty() {
                text += &format!("  {:18} {:8} {}\n", answer.scenario, take.name, sc.failed.join("; "));
            }
        }
        let mut head = String::from("SCORE moment        hit  miss  false\n");
        for (m, name) in MOMENTS.iter().enumerate() {
            head += &format!("SCORE {:12} {:5} {:5} {:6}\n", name, total.moments[m][0], total.moments[m][1], total.moments[m][2]);
        }
        head += &format!("SCORE readings     {} of {}\n", total.checks.0, total.checks.1);
        (total, head + &text)
    }

    /// One scenario, one take, second by second: `SCEN=syn-heavy TAKE=plain cargo test --release -- --ignored card_probe --nocapture`
    #[test]
    #[ignore]
    fn card_probe() {
        let scen = std::env::var("SCEN").unwrap();
        let take = std::env::var("TAKE").unwrap_or("plain".into());
        let s = scenarios::all().into_iter().find(|s| s.name == scen).unwrap();
        let p = play(&s, TAKES.iter().chain([&QUIET]).find(|t| t.name == take).unwrap());
        print(&p);
    }

    /// A recording, second by second: `PROBE=daft.mp3 FROM=40 TO=65 cargo test --release -- --ignored track_probe --nocapture`
    #[test]
    #[ignore]
    fn track_probe() {
        let p = play_file(std::path::Path::new(&std::env::var("PROBE").unwrap())).unwrap();
        print(&p);
    }

    fn print(p: &Played) {
        let var = |k: &str, d: usize| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
        let (from, to) = (var("FROM", 0), var("TO", usize::MAX));
        println!("CARD    t label        energy tensn  full heavy  mosh  solo pulse  loud drive | beat bass body  top lead | centre middle scale  flat | moments");
        let per = (1.0 / p.dt) as usize;
        for (i, w) in p.frames.chunks(per).enumerate() {
            if i < from || i > to {
                continue;
            }
            let m = |get: &dyn Fn(&Frame) -> f32| w.iter().map(get).sum::<f32>() / w.len() as f32;
            let label = p.spans.iter().find(|s| (s.1..s.2).contains(&(i as f32 * per as f32 * p.dt))).map_or("", |s| s.0.as_str());
            let fired: Vec<&str> = (0..5).filter(|&k| w.iter().any(|f| f.moments[k] > 0.5)).map(|k| MOMENTS[k]).collect();
            println!(
                "CARD {:4} {:12} {:6.2} {:5.2} {:5.2} {:5.2} {:5.2} {:5.2} {:5.2} {:5.2} {:5.2} | {:4.2} {:4.2} {:4.2} {:4.2} {:4.2} | {:6.1} {:6.1} {:5.2} {:5.2} | {}",
                i, label, m(&|f| f.energy), m(&|f| f.tension), m(&|f| f.fullness), m(&|f| f.heaviness), m(&|f| f.mosh), m(&|f| f.solo), m(&|f| f.pulse), m(&|f| f.loudness), m(&|f| f.drive),
                m(&|f| f.layers[0]), m(&|f| f.layers[1]), m(&|f| f.layers[2]), m(&|f| f.layers[3]), m(&|f| f.layers[4]), m(&|f| f.front[0]), m(&|f| f.front[1]), m(&|f| f.front[2]), m(&|f| f.flatness), fired.join(" ")
            );
        }
    }

    /// The marks made by ear on real recordings (`marks/*.marks`), each scored
    /// against the recording of that name, where it is on this machine.
    #[test]
    fn marks_by_ear() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let (mut met, mut all) = (0, 0);
        for m in read_marks(&root.join("marks")) {
            let found = ["mp3", "m4a", "flac", "wav"].iter().flat_map(|e| [root.join(format!("{}.{e}", m.name)), root.join(format!("analysis/{}.{e}", m.name))]).find(|p| p.exists());
            let Some(p) = found.and_then(|f| play_file(&f)) else {
                println!("MARKS {:10} no recording here", m.name);
                continue;
            };
            for (ok, line) in score_marks(&m, &p) {
                println!("MARKS {:10} {} {line}", m.name, if ok { "ok  " } else { "MISS" });
                met += ok as usize;
                all += 1;
            }
        }
        println!("MARKS {met} of {all} met");
        assert_eq!(met, all, "marks not met");
    }

    /// Real recordings have no answer key, but a reading that is of the music
    /// is the same when the recording is 3 dB quieter, starts some seconds
    /// later, or has a faint noise floor under it. Each recording here is
    /// played those ways; a moment counts as stable if the other playing has
    /// it too (within 1.5 s), and energy by how far it moves.
    #[test]
    fn real_recordings_read_the_same_played_differently() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let files = recordings(root);
        let only = std::env::var("PROBE").ok();
        const LATER: f32 = 13.7;
        let done = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for path in &files {
                let done = &done;
                scope.spawn(move || {
                    let Ok((samples, ch, rate)) = crate::audio::decode_file(path) else { return };
                    let stereo: Vec<f32> = samples.chunks(ch).flat_map(|c| [c[0], c[if ch > 1 { 1 } else { 0 }]]).collect();
                    let dt = HOP as f32 / rate as f32;
                    let run = |x: &[f32]| frames_of(x, rate as f32);
                    let base = run(&stereo);
                    let quiet: Vec<f32> = stereo.iter().map(|x| x * 0.708).collect();
                    let mut seed = 7u32;
                    let noisy: Vec<f32> = stereo
                        .iter()
                        .map(|x| {
                            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            x + ((seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0) * 0.0017
                        })
                        .collect();
                    let skip = 2 * (LATER * rate as f32) as usize;
                    let takes = [("3 dB quieter", run(&quiet), 0.0), ("noise floor", run(&noisy), 0.0), ("starts later", run(&stereo[skip.min(stereo.len())..]), LATER)];
                    let fired = |frames: &[Frame], m: usize, shift: f32| {
                        let p = Played { frames: frames.to_vec(), dt, spans: Vec::new(), stereo: true };
                        p.fired(m).into_iter().map(|t| t + shift).filter(|t| *t > LATER + 12.0).collect::<Vec<f32>>()
                    };
                    let mut lines = Vec::new();
                    let (mut same, mut all) = (0usize, 0usize);
                    let mut moved = 0.0f32;
                    for (name, frames, shift) in &takes {
                        let mut odd = Vec::new();
                        for m in 0..5 {
                            let (a, b) = (fired(&base, m, 0.0), fired(frames, m, *shift));
                            for (x, y, which) in [(&a, &b, "lost"), (&b, &a, "new")] {
                                for t in x {
                                    all += 1;
                                    if y.iter().any(|u| (u - t).abs() < 1.5) {
                                        same += 1;
                                    } else {
                                        odd.push(format!("{} {which} at {t:.0} s", MOMENTS[m]));
                                    }
                                }
                            }
                        }
                        // Energy, second by second, from where both have settled.
                        let per = (1.0 / dt) as usize;
                        let off = (*shift / dt) as usize;
                        let secs = |f: &[Frame], from: usize| f[from.min(f.len())..].chunks(per).map(|w| w.iter().map(|x| x.energy).sum::<f32>() / w.len() as f32).collect::<Vec<f32>>();
                        let start = ((LATER + 12.0) / dt) as usize;
                        let (a, b) = (secs(&base, start), secs(frames, start - off));
                        let n = a.len().min(b.len()).max(1);
                        let diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum::<f32>() / n as f32;
                        moved = moved.max(diff);
                        lines.push(format!("STABLE {:14} {:13} energy moves by {:.3}  {}", path.file_stem().unwrap().to_string_lossy(), name, diff, odd.join("; ")));
                    }
                    done.lock().unwrap().push((lines, same, all, moved));
                });
            }
        });
        let (mut same, mut all, mut moved) = (0, 0, 0.0f32);
        let mut done = done.into_inner().unwrap();
        done.sort_by(|a, b| a.0.cmp(&b.0));
        for (lines, s, a, m) in done {
            lines.iter().for_each(|l| println!("{l}"));
            same += s;
            all += a;
            moved = moved.max(m);
        }
        println!("STABLE moments the same {} of {} ({:.0} %), energy moves by {:.3} at most", same, all, 100.0 * same as f32 / all.max(1) as f32, moved);
        if only.is_none() && all > 0 {
            assert!(same as f32 / all as f32 >= STABLE.0 && moved <= STABLE.1, "under the floor {STABLE:?}");
        }
    }

    /// The least of the moments that must be the same, and the most energy may move.
    const STABLE: (f32, f32) = (0.9, 0.1);

    /// The recordings on this machine, one of each name.
    fn recordings(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files: Vec<std::path::PathBuf> = [root.to_path_buf(), root.join("analysis")]
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|d| d.flatten().map(|f| f.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "mp3" || e == "m4a" || e == "flac") && std::fs::metadata(p).is_ok())
            .collect();
        files.sort_by_key(|p| p.file_name().map(|n| n.to_owned()));
        files.dedup_by_key(|p| p.file_name().map(|n| n.to_owned()));
        let only = std::env::var("PROBE").ok();
        files.retain(|p| only.as_deref().map_or(true, |o| p.to_string_lossy().contains(o)));
        files
    }

    /// Real music with events put into it, as a DJ does: the fullest 44 s of
    /// each recording, with 12 s in the middle filtered. The sound and the
    /// mix are real; what happens at 16 s and at 28 s is known.
    ///
    /// - **filter build**: the lows are swept out (a high-pass rising from
    ///   150 Hz to 1.2 kHz), then everything is back at once: the energy is
    ///   held back, and its return is everyone in and breaks loose;
    /// - **muffled**: everything above 250 Hz is cut at once, then back:
    ///   layers leave, and come back in;
    /// - **voice out**: what is the same left and right is taken out above
    ///   200 Hz (the singer, mostly), then back: someone in front comes in.
    #[test]
    fn real_music_with_made_events() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let (a_end, b_end, c_end) = (16.0f32, 28.0f32, 44.0f32);
        let done = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for path in recordings(root) {
                let done = &done;
                scope.spawn(move || {
                    let Ok((samples, ch, rate)) = crate::audio::decode_file(&path) else { return };
                    let rate = rate as f32;
                    let stereo: Vec<f32> = samples.chunks(ch).flat_map(|c| [c[0], c[if ch > 1 { 1 } else { 0 }]]).collect();
                    let dt = HOP as f32 / rate;
                    // The fullest 44 s, not in the first 20.
                    let base = frames_of(&stereo, rate);
                    let (n, from) = ((c_end / dt) as usize, (20.0 / dt) as usize);
                    if base.len() < from + n + 1 {
                        return;
                    }
                    let mut sum: f32 = base[from..from + n].iter().map(|f| f.fullness.min(f.energy)).sum();
                    let (mut best, mut at) = (sum, from);
                    for i in from + 1..base.len() - n {
                        sum += base[i + n - 1].fullness.min(base[i + n - 1].energy) - base[i - 1].fullness.min(base[i - 1].energy);
                        if sum > best {
                            (best, at) = (sum, i);
                        }
                    }
                    let start = 2 * (at as f32 * dt * rate) as usize;
                    let seg = &stereo[start..(start + 2 * (c_end * rate) as usize).min(stereo.len())];
                    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let mut lines = Vec::new();
                    let (mut met, mut all) = (0, 0);
                    let spans = || vec![("full".to_string(), 0.0, a_end), ("filtered".to_string(), a_end, b_end), ("back".to_string(), b_end, c_end)];
                    // As it is on the record: what the filtered playings are held against.
                    let plain = Played { frames: frames_of(seg, rate), dt, spans: spans(), stereo: true };
                    if std::env::var("SHOW").is_ok_and(|k| k == "plain") {
                        print(&plain);
                    }
                    for kind in ["filter build", "muffled", "voice out"] {
                        // Two one-pole filters in a row per channel.
                        let mut state = [[0.0f32; 2]; 2];
                        let mut out = Vec::with_capacity(seg.len());
                        for (i, pair) in seg.chunks_exact(2).enumerate() {
                            let t = i as f32 / rate;
                            if t < a_end || t >= b_end {
                                state = [[pair[0]; 2], [pair[1]; 2]];
                                out.extend_from_slice(pair);
                                continue;
                            }
                            if kind == "voice out" {
                                // What is the same left and right goes, above the bass: the singer, mostly.
                                let (mid, side) = (0.5 * (pair[0] + pair[1]), 0.5 * (pair[0] - pair[1]));
                                let k = 1.0 - (-std::f32::consts::TAU * 200.0 / rate).exp();
                                state[0][0] += k * (mid - state[0][0]);
                                state[0][1] += k * (state[0][0] - state[0][1]);
                                out.extend_from_slice(&[state[0][1] + side, state[0][1] - side]);
                                continue;
                            }
                            let along = (t - a_end) / (b_end - a_end);
                            let hz = if kind == "muffled" { 250.0 } else { 150.0 * 8f32.powf(along) };
                            let k = 1.0 - (-std::f32::consts::TAU * hz / rate).exp();
                            for c in 0..2 {
                                state[c][0] += k * (pair[c] - state[c][0]);
                                state[c][1] += k * (state[c][0] - state[c][1]);
                                // The low-passed sound, or what is left without it.
                                out.push(if kind == "muffled" { state[c][1] } else { pair[c] - 2.0 * state[c][0] + state[c][1] });
                            }
                        }
                        let p = Played { frames: frames_of(&out, rate), dt, spans: spans(), stereo: true };
                        if std::env::var("SHOW").is_ok_and(|k| k == kind) {
                            print(&p);
                        }
                        let near = |m: usize, t: f32| p.fired(m).into_iter().any(|f| (t - EARLY..t + LATE).contains(&f));
                        let (full, thin, back) = (p.mean("full", 0, (0.6, 1.0), energy), p.settled("filtered", 0, energy), p.settled("back", 0, energy));
                        // Held against the same seconds untouched: the record moves on its own too.
                        let (was_thin, was_back) = (plain.settled("filtered", 0, energy), plain.settled("back", 0, energy));
                        // Away from the two made events, nothing may fire that the record does not have.
                        let made = |t: f32| (a_end - EARLY..a_end + LATE + 1.5).contains(&t) || (b_end - EARLY..b_end + LATE + 1.5).contains(&t);
                        let stray = (0..5).flat_map(|m| p.fired(m).into_iter().map(move |t| (m, t)))// (What the record does next still breaks loose from the tension that was made.)
                            .filter(|&(m, t)| t > 5.0 && !made(t) && !(m == 4 && (b_end..b_end + 9.0).contains(&t)) && !plain.fired(m).iter().any(|u| (u - t).abs() < 2.0)).count();
                        let whole = {
                            let (i, j) = ((b_end / dt) as usize, ((b_end + 4.0) / dt) as usize);
                            plain.frames[i..j].iter().map(|f| f.fullness).sum::<f32>() / (j - i) as f32 > 0.8
                        };
                        let high = {
                            let (i, j) = ((b_end / dt) as usize, ((b_end + 4.0) / dt) as usize);
                            plain.frames[i..j].iter().map(|f| f.energy).sum::<f32>() / (j - i) as f32 > 0.7
                        };
                        let lead = |f: &Frame| f.layers[4];
                        let (led, unled) = (plain.settled("filtered", 0, lead), p.settled("filtered", 0, lead));
                        if kind == "voice out" {
                            // Only where someone is in front on the record.
                            if led < 0.6 {
                                lines.push(format!("MADE {name:10} {kind:12} nobody in front there (lead {led:.2}): not asked"));
                                continue;
                            }
                            let checks = [
                                ("the lead is gone while it is out", unled < led - 0.3),
                                ("the energy is lower without it", thin < was_thin - 0.04),
                                ("and is back after", (back - was_back).abs() < 0.1),
                                ("it comes in at the return", near(0, b_end) || near(1, b_end) || near(4, b_end)),
                                ("nothing else fires", stray == 0),
                            ];
                            let failed: Vec<&str> = checks.iter().filter(|c| !c.1).map(|c| c.0).collect();
                            met += checks.len() - failed.len();
                            all += checks.len();
                            let fired: Vec<String> = (0..5).flat_map(|m| p.fired(m).into_iter().map(move |t| format!("{} {t:.0}", MOMENTS[m]))).collect();
                            lines.push(format!("MADE {name:10} {kind:12} lead {led:.2} / {unled:.2}, energy {was_thin:.2} / {thin:.2}, back {back:.2} | {} | {}", fired.join(", "), if failed.is_empty() { "ok".to_string() } else { format!("NOT: {}", failed.join("; ")) }));
                            continue;
                        }
                        let mut checks: Vec<(&str, bool)> = vec![
                            ("the energy drops while filtered", thin < was_thin - 0.1),
                            ("and is back after", (back - was_back).abs() < 0.1),
                            // Everyone, where the record is the whole band there; else what left comes in again.
                            if whole { ("everyone in at the return", near(1, b_end)) } else { ("an entrance at the return", near(0, b_end) || near(1, b_end)) },
                            ("nothing else fires", stray == 0),
                        ];
                        if kind == "muffled" {
                            checks.push(("layers leave at the cut", near(2, a_end)));
                        } else {
                            // (Breaking loose is into high energy: where the record is that, there.)
                            if high {
                                checks.push(("it breaks loose at the return", near(4, b_end)));
                            }
                            checks.push(("tension is held while filtered", p.mean("filtered", 0, (0.5, 1.0), tension) > plain.mean("filtered", 0, (0.5, 1.0), tension) + 0.05));
                        }
                        let failed: Vec<&str> = checks.iter().filter(|c| !c.1).map(|c| c.0).collect();
                        met += checks.len() - failed.len();
                        all += checks.len();
                        let fired: Vec<String> = (0..5).flat_map(|m| p.fired(m).into_iter().map(move |t| format!("{} {t:.0}", MOMENTS[m]))).collect();
                        lines.push(format!(
                            "MADE {name:10} {kind:12} from {:.0} s: energy {full:.2} / {thin:.2} / {back:.2}, tension {:.2} / {:.2} | {} | {}",
                            at as f32 * dt,
                            p.mean("full", 0, (0.5, 1.0), tension),
                            p.mean("filtered", 0, (0.5, 1.0), tension),
                            fired.join(", "),
                            if failed.is_empty() { "ok".to_string() } else { format!("NOT: {}", failed.join("; ")) }
                        ));
                    }
                    done.lock().unwrap().push((lines, met, all));
                });
            }
        });
        let mut done = done.into_inner().unwrap();
        done.sort_by(|a, b| a.0.cmp(&b.0));
        let (mut met, mut all) = (0, 0);
        for (lines, m, a) in done {
            lines.iter().for_each(|l| println!("{l}"));
            met += m;
            all += a;
        }
        println!("MADE {met} of {all} met ({:.0} %)", 100.0 * met as f32 / all.max(1) as f32);
        if std::env::var("PROBE").is_err() && all > 0 {
            assert!(met as f32 / all as f32 >= MADE, "under the floor {MADE}");
        }
    }

    /// The least of the made events that must be met.
    const MADE: f32 = 0.85;

    /// What happens in the recordings themselves, found with hindsight and
    /// without the analyser: the mix split into lows (under 120 Hz), middle
    /// (300 Hz–3 kHz) and top (over 6 kHz) by plain filters, each band's level
    /// in the 6 s after a moment against the 6 s before it (medians of
    /// half-second blocks). The analyser hears the music once, as it comes;
    /// this looks at both sides of every moment.
    ///
    /// - a band **comes in** where it is 10 dB up, and then within 12 dB of
    ///   the loudest it gets, at once (6 dB of it within 3 s; a swell is no
    ///   entrance): an entrance, everyone in or breaking loose must fire there;
    /// - the bands **leave** where two of them are 10 dB down, or the whole
    ///   mix 8 dB: an exit must fire;
    /// - the mix **rises** or **falls** where it is 5 dB up or down: the
    ///   energy must go the same way.
    ///
    /// A voice coming in over a band moves no band by 10 dB, so this says
    /// nothing of entrances it does not see: those are counted, not judged.
    #[test]
    fn real_recordings_against_hindsight() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let done = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for path in recordings(root) {
                let done = &done;
                scope.spawn(move || {
                    let Ok((samples, ch, rate)) = crate::audio::decode_file(&path) else { return };
                    let rate = rate as f32;
                    let stereo: Vec<f32> = samples.chunks(ch).flat_map(|c| [c[0], c[if ch > 1 { 1 } else { 0 }]]).collect();
                    let dt = HOP as f32 / rate;
                    let p = Played { frames: frames_of(&stereo, rate), dt, spans: Vec::new(), stereo: true };
                    // Four levels per half second: lows, middle, top, everything.
                    let k = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate).exp();
                    let (k_low, k_mid_lo, k_mid_hi, k_top) = (k(120.0), k(300.0), k(3000.0), k(6000.0));
                    let block = (0.5 * rate) as usize;
                    let mut st = [0.0f32; 8];
                    let mut levels: Vec<[f32; 4]> = Vec::new();
                    let mut sum = [0.0f32; 4];
                    for (i, pair) in stereo.chunks_exact(2).enumerate() {
                        let x = 0.5 * (pair[0] + pair[1]);
                        st[0] += k_low * (x - st[0]);
                        st[1] += k_low * (st[0] - st[1]);
                        st[2] += k_mid_lo * (x - st[2]);
                        st[3] += k_mid_lo * (st[2] - st[3]);
                        let over_300 = x - 2.0 * st[2] + st[3];
                        st[4] += k_mid_hi * (over_300 - st[4]);
                        st[5] += k_mid_hi * (st[4] - st[5]);
                        st[6] += k_top * (x - st[6]);
                        st[7] += k_top * (st[6] - st[7]);
                        let top = x - 2.0 * st[6] + st[7];
                        for (s, v) in sum.iter_mut().zip([st[1], st[5], top, x]) {
                            *s += v * v;
                        }
                        if (i + 1) % block == 0 {
                            levels.push(sum.map(|s| 10.0 * (s / block as f32 + 1e-10).log10()));
                            sum = [0.0; 4];
                        }
                    }
                    let n = levels.len();
                    let median = |b: usize, from: usize, to: usize| {
                        let mut v: Vec<f32> = levels[from..to].iter().map(|l| l[b]).collect();
                        v.sort_by(f32::total_cmp);
                        v[v.len() / 2]
                    };
                    let top_of: [f32; 4] = std::array::from_fn(|b| {
                        let mut v: Vec<f32> = levels.iter().map(|l| l[b]).collect();
                        v.sort_by(f32::total_cmp);
                        v[v.len() * 9 / 10]
                    });
                    // The step of each band at each half second (from 12 s in to 8 s before the end).
                    let steps: Vec<(usize, [f32; 4], [f32; 4], [f32; 4])> = (24..n.saturating_sub(28))
                        .map(|i| {
                            let before: [f32; 4] = std::array::from_fn(|b| median(b, i - 13, i - 1));
                            let after: [f32; 4] = std::array::from_fn(|b| median(b, i + 1, (i + 13).min(n)));
                            (i, std::array::from_fn(|b| after[b] - before[b]), before, after)
                        })
                        .collect();
                    // One event where a measure is over its line: at its peak, 5 s apart at least.
                    let events = |up: bool, measure: &dyn Fn(&(usize, [f32; 4], [f32; 4], [f32; 4])) -> f32| {
                        let mut out: Vec<(f32, f32)> = Vec::new();
                        for s in &steps {
                            let (t, m) = (s.0 as f32 * 0.5, measure(s));
                            if m <= 0.0 {
                                continue;
                            }
                            match out.last_mut() {
                                Some(last) if t - last.0 < 5.0 => {
                                    if m > last.1 {
                                        *last = (t, m);
                                    }
                                }
                                _ => out.push((t, m)),
                            }
                        }
                        // Timed at the jump itself: where the whole mix moves most its way between one 1.5 s and the
                        // next (the medians see a step up to half their window early).
                        out.into_iter()
                            .map(|e| {
                                let i = (e.0 * 2.0) as usize;
                                let at = (i.saturating_sub(4).max(3)..(i + 19).min(n - 3)).max_by(|&a, &b| {
                                    let jump = |j: usize| (median(3, j, j + 3) - median(3, j - 3, j)) * if up { 1.0 } else { -1.0 };
                                    jump(a).total_cmp(&jump(b))
                                }).unwrap_or(i);
                                at as f32 * 0.5
                            })
                            .collect::<Vec<f32>>()
                    };
                    let present = |b: usize, db: f32| db > top_of[b] - 12.0;
                    // At once, not a swell: 6 dB of it between the 1.5 s before and the 1.5 s after.
                    let sudden = |b: usize, i: usize, up: bool| {
                        (i.saturating_sub(3)..(i + 4).min(n - 3)).filter(|&j| j >= 3).any(|j| {
                            let d = median(b, j, j + 3) - median(b, j - 3, j);
                            if up { d >= 6.0 } else { d <= -6.0 }
                        })
                    };
                    let came = events(true, &|s| (0..3).filter(|&b| s.1[b] >= 10.0 && present(b, s.3[b]) && sudden(b, s.0, true)).map(|b| s.1[b] - 9.0).fold(0.0, f32::max));
                    let left = events(false, &|s| {
                        let gone = (0..3).filter(|&b| s.1[b] <= -10.0 && present(b, s.2[b]) && sudden(b, s.0, false)).count();
                        if gone >= 2 || (s.1[3] <= -8.0 && present(3, s.2[3]) && sudden(3, s.0, false)) { 1.0 - s.1[3].min(0.0) } else { 0.0 }
                    });
                    let rose = events(true, &|s| if s.1[3] >= 5.0 && present(3, s.3[3]) { s.1[3] } else { 0.0 });
                    let fell = events(false, &|s| if s.1[3] <= -5.0 && present(3, s.2[3]) { -s.1[3] } else { 0.0 });

                    let energy_at = |from: f32, to: f32| {
                        let (i, j) = (((from / dt) as usize).min(p.frames.len() - 1), ((to / dt) as usize).min(p.frames.len()));
                        p.frames[i..j.max(i + 1)].iter().map(|f| f.energy).sum::<f32>() / (j.max(i + 1) - i) as f32
                    };
                    let fired = |m: usize, t: f32, late: f32| p.fired(m).into_iter().any(|f| (t - 2.0..t + late).contains(&f));
                    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let mut lines = Vec::new();
                    let mut tally = [[0usize; 2]; 4];
                    let mut note = |kind: usize, what: &str, t: f32, ok: bool, detail: String| {
                        tally[kind][0] += ok as usize;
                        tally[kind][1] += 1;
                        lines.push(format!("HIND {name:10} {} {what:9} at {:3.0} s  {detail}", if ok { "ok  " } else { "MISS" }, t));
                    };
                    for &t in &came {
                        // (A band that was there coming back 10 dB louder is no entrance, and breaks loose.)
                        // (Nor can the bands tell a new instrument from the same one played 10 dB
                        // louder: that is a rise in energy, and counts where it is a marked one.)
                        let (a, b) = (energy_at(t - 6.0, t - 1.0), energy_at(t + 1.0, t + 6.0));
                        note(0, "comes in", t, fired(0, t, 4.5) || fired(1, t, 4.5) || fired(4, t, 4.5) || b > a + 0.12, format!("energy {a:.2} -> {b:.2}"));
                    }
                    for &t in &left {
                        let (a, b) = (energy_at(t - 6.0, t - 1.0), energy_at(t + 1.0, t + 6.0));
                        note(1, "leaves", t, fired(2, t, 5.5) || b < a - 0.12, format!("energy {a:.2} -> {b:.2}"));
                    }
                    for (&t, up) in rose.iter().map(|t| (t, true)).chain(fell.iter().map(|t| (t, false))) {
                        let (a, b) = (energy_at(t - 6.0, t - 1.0), energy_at(t + 1.0, t + 6.0));
                        note(if up { 2 } else { 3 }, if up { "rises" } else { "falls" }, t, if up { b > (a + 0.06).min(1.2 * a + 0.01) } else { b < (a - 0.06).max(a / 1.2 - 0.01) }, format!("energy {a:.2} -> {b:.2}"));
                    }
                    // What fired with nothing to show for it in the bands (not judged: a voice shows in none).
                    let unseen = |m: usize, list: &[f32]| p.fired(m).into_iter().filter(|f| *f > 12.0 && !list.iter().any(|t| (t - 4.5..t + 2.0).contains(f))).count();
                    let seen: Vec<f32> = came.iter().chain(&rose).copied().collect();
                    let gone: Vec<f32> = left.iter().chain(&fell).copied().collect();
                    lines.push(format!("HIND {name:10} unseen by the bands: {} of {} entrances and everyone-ins, {} of {} exits", unseen(0, &seen) + unseen(1, &seen), p.fired(0).len() + p.fired(1).len(), unseen(2, &gone), p.fired(2).len()));
                    done.lock().unwrap().push((lines, tally));
                });
            }
        });
        let mut done = done.into_inner().unwrap();
        done.sort_by(|a, b| a.0.cmp(&b.0));
        let mut tally = [[0usize; 2]; 4];
        for (lines, t) in done {
            lines.iter().for_each(|l| println!("{l}"));
            for k in 0..4 {
                tally[k][0] += t[k][0];
                tally[k][1] += t[k][1];
            }
        }
        let (met, all) = (tally.iter().map(|t| t[0]).sum::<usize>(), tally.iter().map(|t| t[1]).sum::<usize>());
        println!("HIND comes in {} of {}, leaves {} of {}, rises {} of {}, falls {} of {}: {met} of {all} ({:.0} %)", tally[0][0], tally[0][1], tally[1][0], tally[1][1], tally[2][0], tally[2][1], tally[3][0], tally[3][1], 100.0 * met as f32 / all.max(1) as f32);
        if std::env::var("PROBE").is_err() && all > 0 {
            assert!(met as f32 / all as f32 >= HINDSIGHT, "under the floor {HINDSIGHT}");
        }
    }

    /// The least of what hindsight finds that must be met.
    const HINDSIGHT: f32 = 0.7;

    #[test]
    fn scorecard() {
        let (total, text) = card(&TAKES);
        println!("{text}");
        let rates = |total: &Score| {
            let (hit, miss, wrong) = total.moments.iter().fold((0, 0, 0), |a, m| (a.0 + m[0], a.1 + m[1], a.2 + m[2]));
            (hit as f32 / (hit + miss).max(1) as f32, hit as f32 / (hit + wrong).max(1) as f32, total.checks.0 as f32 / total.checks.1.max(1) as f32)
        };
        let (recall, precision, readings) = rates(&total);
        println!("SCORE moments found {:.0} %, moments right {:.0} %, readings {:.0} %", 100.0 * recall, 100.0 * precision, 100.0 * readings);
        // Whole card only: a part of it (`SCEN`, `TAKE`) is for looking, not for passing.
        if std::env::var("SCEN").is_err() && std::env::var("TAKE").is_err() {
            let quiet = rates(&card(&[QUIET]).0);
            println!("SCORE at -18 dB (not counted): found {:.0} %, right {:.0} %, readings {:.0} %", 100.0 * quiet.0, 100.0 * quiet.1, 100.0 * quiet.2);
            assert!(recall >= FLOOR.0 && precision >= FLOOR.1 && readings >= FLOOR.2, "under the floor {FLOOR:?}");
        }
    }

    /// The least the card may read: moments found, moments right, readings.
    const FLOOR: (f32, f32, f32) = (0.88, 0.85, 0.9);
}
