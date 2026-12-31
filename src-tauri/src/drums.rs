//! 無料キット（808風・合成）の10音と、1音4変種の合成。
//!
//! キック以外の9音は、この1つのファイルの「音ごとの数値の表」[`DRUM_SPECS`] から
//! 合成する。キックの波形だけは `kick.rs` が持つ（既存の合成をそのまま使う）が、
//! 音量の釣り合い・止め合い・変種の振れ幅はここの定数にまとめている。
//!
//! 合成は起動時に1回だけ。乱数の種は音の番号と変種の番号から決まるので、
//! 何度合成しても同じ波形になる（テストと WAV 書き出しが再現できる）。
//!
//! 作り方は [`Recipe`] の3通り。スネア・ハイハット・クラップ・タムは音程・金属・ノイズの成分を足す。
//! リム・クラッシュ・ライドは、聞き比べで決めた音（#57）の再現で、響きの一覧（[`tables`]）から作る。
//!
//! ## 調整のしかた（何を変えると何が変わるか）
//!
//! | 数値 | 変えると |
//! |---|---|
//! | `peak` | その音の大きさ（他の音との釣り合い）。波形の最大値をこの値に揃える |
//! | `duration_sec` / `fade_out_sec` | 鳴る長さ / 末尾のフェード。フェード開始時点で十分小さく、かつ最低音の1.5周期以上の長さが要る（テストが見張る） |
//! | `tone.start_hz` `tone.end_hz` `tone.pitch_decay_sec` | 太鼓の音程と、叩いた瞬間の音程の落ち方 |
//! | `tone.decay_sec` / `tone.level` | 音程成分の伸び / 他の成分との混ざり具合 |
//! | `metal.*` | ハイハットの金属感（6つの矩形波）。`hp_hz` を上げるほど細く高く聞こえる |
//! | `noise.level` / `noise.decay_sec` | ザーッという成分の量と伸び |
//! | `noise.hp_hz` / `noise.lp_hz` | ノイズの低域・高域を削る位置（音の明るさ・太さ） |
//! | `noise.bursts` `burst_gap_sec` `burst_decay_sec` | クラップの「パパパッ」と重なる回数・間隔・各回の短さ |
//! | rim の `resonators` の `hz` `decay_sec` `level` | リムの「カッ」の高さ・伸び・混ざり具合。叩いた瞬間の雑音で鳴らす3つの共鳴 |
//! | rim の `click_level` / `click_decay_sec` | リムを叩いた瞬間の「チッ」の量と短さ |
//! | crash・ride の `banks` の `level` `attack_sec` | 響きの束の混ざり具合と立ち上がり。ライドは「カン」と薄い余韻の2束 |
//! | crash・ride の `noises` | 「シャッ」という雑音の量・範囲・伸び。クラッシュは短い山と長い余韻の2つ |
//! | crash の `drive` | 音のつぶし具合。上げるほど密度が増し、叩いた瞬間の山が低くなる |
//! | `PITCH_SPREAD` / `DECAY_SPREAD` | 変種の高さ（±1.5%）と減衰（±5%）の振れ幅 |
//! | `VARIANT_PITCH_STEPS` / `VARIANT_DECAY_STEPS` | 4つの変種それぞれが振れ幅のどこに当たるか（-1〜+1） |

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use crate::kick;
use crate::voices::Kit;

mod tables;

/// 1音あたりの変種の数。
pub const VARIANT_COUNT: usize = 4;

/// ハイハット（閉じ・開き）が共有する止め合いの組の番号。
pub const HAT_CHOKE_GROUP: u8 = 1;
/// クラッシュだけの止め合いの組。新しいクラッシュが前のクラッシュを止める。
///
/// 余韻が長いので、組が無いと文字キーで速く打ったときに同時発音の16音を使い切り、
/// ほかのキーの音が鳴らなくなる。ハイハット・ライドとは組を分け、互いには止めない。
pub const CRASH_CHOKE_GROUP: u8 = 2;
/// ライドだけの止め合いの組。理由はクラッシュと同じ。
pub const RIDE_CHOKE_GROUP: u8 = 3;

/// 変種の高さの振れ幅（比率）。±1.5%。
const PITCH_SPREAD: f32 = 0.015;
/// 変種の減衰時間の振れ幅（比率）。±5%。
const DECAY_SPREAD: f32 = 0.05;
/// 変種ごとの高さの位置（-1〜+1）。変種0は基準の音（振れなし）。
const VARIANT_PITCH_STEPS: [f32; VARIANT_COUNT] = [0.0, -1.0, 1.0, 0.5];
/// 変種ごとの減衰の位置（-1〜+1）。高さと同じ向きに揃えないよう、組み合わせを散らしてある。
const VARIANT_DECAY_STEPS: [f32; VARIANT_COUNT] = [0.0, 1.0, -1.0, -0.5];

/// 変種 `variant` の（高さの倍率, 減衰時間の倍率）。
pub fn variant_scales(variant: usize) -> (f32, f32) {
    let v = variant % VARIANT_COUNT;
    (1.0 + PITCH_SPREAD * VARIANT_PITCH_STEPS[v], 1.0 + DECAY_SPREAD * VARIANT_DECAY_STEPS[v])
}

/// 音程のある成分（サイン波）。`level` が 0 なら使わない。
pub struct Tone {
    pub start_hz: f32,
    pub end_hz: f32,
    /// 音程が `start_hz` から `end_hz` へ落ちる時定数（秒）。
    pub pitch_decay_sec: f32,
    pub decay_sec: f32,
    pub level: f32,
}

/// 金属的な成分（808のハイハットと同じ6つの矩形波の和）。`level` が 0 なら使わない。
pub struct Metal {
    pub level: f32,
    pub decay_sec: f32,
    /// ハイパスの位置（Hz）。2段かける。
    pub hp_hz: f32,
}

/// ノイズ成分。`level` が 0 なら使わない。
pub struct Noise {
    pub level: f32,
    pub decay_sec: f32,
    /// 0 なら無効。
    pub hp_hz: f32,
    /// 0 なら無効。
    pub lp_hz: f32,
    /// ノイズを重ねて鳴らす回数（クラップ用。1なら普通の1回）。最後の1回だけ `decay_sec` で伸びる。
    pub bursts: u32,
    pub burst_gap_sec: f32,
    pub burst_decay_sec: f32,
}

/// 響きの1本（サイン波）。（周波数Hz, 強さ, 減衰秒, 位相）。
pub type Mode = (f64, f64, f64, f64);

/// 響きの束。先頭 0.1 秒の実効値を 1 に揃えてから `level` を掛ける。
pub struct ModeBank {
    pub level: f64,
    /// 立ち上がりの時定数（秒）。
    pub attack_sec: f64,
    pub modes: &'static [Mode],
}

/// 範囲を絞った雑音。減衰を掛ける前の実効値を 1 に揃えてから `level` を掛ける。
pub struct BandNoise {
    pub level: f64,
    pub low_hz: f64,
    pub high_hz: f64,
    pub decay_sec: f64,
    /// 立ち上がりの時定数（秒）。0 なら最初から鳴る。
    pub attack_sec: f64,
}

/// 叩いた瞬間の雑音で鳴らす共鳴。最大値を 1 に揃えてから `level` を掛ける。
pub struct Resonator {
    pub hz: f64,
    pub decay_sec: f64,
    pub level: f64,
}

/// 音の作り方。
pub enum Recipe {
    /// 音程・金属・ノイズの3成分を足す。
    Layered { tone: Tone, metal: Metal, noise: Noise },
    /// 叩いた瞬間の短い雑音と、それで鳴らした共鳴を足す。
    Rim { resonators: &'static [Resonator], click_level: f64, click_decay_sec: f64 },
    /// 多数の響きの束と雑音を足す。`drive` があれば、その倍率を掛けて tanh でつぶす。
    Cymbal { banks: &'static [ModeBank], noises: &'static [BandNoise], drive: Option<f32> },
}

/// 1音ぶんの合成の数値。
pub struct DrumSpec {
    /// 設定ファイルに保存される名前（設計の正本の表のとおり）。
    pub name: &'static str,
    pub choke_group: Option<u8>,
    /// 波形の最大値。音ごとの音量の釣り合いはここで決める。
    pub peak: f32,
    pub duration_sec: f32,
    /// 末尾のフェードアウト（余弦）。フェード開始時点でほぼ無音で、かつ最低音の1周期より十分長いこと。
    pub fade_out_sec: f32,
    pub recipe: Recipe,
}

const NO_TONE: Tone = Tone { start_hz: 0.0, end_hz: 0.0, pitch_decay_sec: 1.0, decay_sec: 1.0, level: 0.0 };
const NO_METAL: Metal = Metal { level: 0.0, decay_sec: 1.0, hp_hz: 0.0 };
const NO_NOISE: Noise =
    Noise { level: 0.0, decay_sec: 1.0, hp_hz: 0.0, lp_hz: 0.0, bursts: 1, burst_gap_sec: 0.0, burst_decay_sec: 1.0 };

/// キック（波形は `kick.rs`）の最大値。音量の釣り合いの基準。
#[cfg(test)]
pub const KICK_PEAK: f32 = kick::PEAK_AMPLITUDE;

/// 808の6つの矩形波の周波数（Hz）。ハイハットの金属感の元。
const METAL_FREQS_HZ: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];

/// キック以外の9音の数値表。音の釣り合い（`peak`）は仮値。
///
/// 新しい音は必ず末尾に足す。変種の乱数の種は表の順番から決まるので、途中に入れると後ろの音の波形が変わる。
pub const DRUM_SPECS: [DrumSpec; 9] = [
    DrumSpec {
        name: "snare",
        choke_group: None,
        peak: 0.8,
        duration_sec: 0.4,
        fade_out_sec: 0.04,
        recipe: Recipe::Layered {
            tone: Tone { start_hz: 220.0, end_hz: 180.0, pitch_decay_sec: 0.02, decay_sec: 0.07, level: 0.6 },
            metal: NO_METAL,
            noise: Noise { level: 1.0, decay_sec: 0.11, hp_hz: 1200.0, lp_hz: 9000.0, ..NO_NOISE },
        },
    },
    DrumSpec {
        name: "hat_closed",
        choke_group: Some(HAT_CHOKE_GROUP),
        peak: 0.45,
        duration_sec: 0.16,
        fade_out_sec: 0.025,
        recipe: Recipe::Layered {
            tone: NO_TONE,
            metal: Metal { level: 1.0, decay_sec: 0.03, hp_hz: 6000.0 },
            noise: Noise { level: 0.5, decay_sec: 0.03, hp_hz: 7000.0, ..NO_NOISE },
        },
    },
    DrumSpec {
        name: "hat_open",
        choke_group: Some(HAT_CHOKE_GROUP),
        peak: 0.5,
        duration_sec: 0.8,
        fade_out_sec: 0.06,
        recipe: Recipe::Layered {
            tone: NO_TONE,
            metal: Metal { level: 1.0, decay_sec: 0.16, hp_hz: 6000.0 },
            noise: Noise { level: 0.5, decay_sec: 0.16, hp_hz: 7000.0, ..NO_NOISE },
        },
    },
    DrumSpec {
        name: "clap",
        choke_group: None,
        peak: 0.7,
        duration_sec: 0.5,
        fade_out_sec: 0.05,
        recipe: Recipe::Layered {
            tone: NO_TONE,
            metal: NO_METAL,
            noise: Noise {
                level: 1.0,
                decay_sec: 0.11,
                hp_hz: 900.0,
                lp_hz: 3200.0,
                bursts: 4,
                burst_gap_sec: 0.011,
                burst_decay_sec: 0.004,
            },
        },
    },
    DrumSpec {
        name: "rim",
        choke_group: None,
        peak: 0.43,
        duration_sec: 0.25,
        fade_out_sec: 0.03,
        recipe: Recipe::Rim {
            resonators: &[
                Resonator { hz: 1250.0, decay_sec: 0.022, level: 0.6 },
                Resonator { hz: 2350.0, decay_sec: 0.03, level: 1.0 },
                Resonator { hz: 3900.0, decay_sec: 0.014, level: 0.45 },
            ],
            click_level: 0.35,
            click_decay_sec: 0.0012,
        },
    },
    DrumSpec {
        name: "tom_low",
        choke_group: None,
        peak: 0.8,
        duration_sec: 0.7,
        fade_out_sec: 0.06,
        recipe: Recipe::Layered {
            tone: Tone { start_hz: 150.0, end_hz: 100.0, pitch_decay_sec: 0.04, decay_sec: 0.2, level: 1.0 },
            metal: NO_METAL,
            noise: Noise { level: 0.04, decay_sec: 0.01, hp_hz: 800.0, ..NO_NOISE },
        },
    },
    DrumSpec {
        name: "tom_high",
        choke_group: None,
        peak: 0.75,
        duration_sec: 0.55,
        fade_out_sec: 0.05,
        recipe: Recipe::Layered {
            tone: Tone { start_hz: 260.0, end_hz: 170.0, pitch_decay_sec: 0.035, decay_sec: 0.15, level: 1.0 },
            metal: NO_METAL,
            noise: Noise { level: 0.04, decay_sec: 0.01, hp_hz: 800.0, ..NO_NOISE },
        },
    },
    DrumSpec {
        name: "crash",
        choke_group: Some(CRASH_CHOKE_GROUP),
        peak: 0.37,
        duration_sec: 1.5,
        fade_out_sec: 0.25,
        recipe: Recipe::Cymbal {
            banks: &[ModeBank { level: 1.0, attack_sec: 0.004, modes: &tables::CRASH_MODES }],
            // 長い余韻と、叩いた瞬間の短い山。
            noises: &[
                BandNoise { level: 0.8, low_hz: 3875.0, high_hz: 18_000.0, decay_sec: 0.33, attack_sec: 0.006 },
                BandNoise { level: 1.3, low_hz: 2325.0, high_hz: 17_000.0, decay_sec: 0.03, attack_sec: 0.0 },
            ],
            drive: Some(0.35),
        },
    },
    DrumSpec {
        name: "ride",
        choke_group: Some(RIDE_CHOKE_GROUP),
        peak: 0.8,
        duration_sec: 0.9,
        fade_out_sec: 0.2,
        recipe: Recipe::Cymbal {
            // 叩いた瞬間の「カン」と、後ろに薄く残る響き。
            banks: &[
                ModeBank { level: 1.0, attack_sec: 0.0005, modes: &tables::RIDE_PING },
                ModeBank { level: 0.15, attack_sec: 0.005, modes: &tables::RIDE_WASH },
            ],
            noises: &[BandNoise {
                level: 1.1,
                low_hz: 3500.0,
                high_hz: 11_000.0,
                decay_sec: 0.004,
                attack_sec: 0.0,
            }],
            drive: None,
        },
    },
];

impl DrumSpec {
    /// 使っている成分のうち最も低い周波数（Hz）。フェード長がこの1周期より十分長いかの確認に使う。
    #[cfg(test)]
    pub fn lowest_hz(&self) -> f32 {
        let mut lowest = f32::MAX;
        match &self.recipe {
            Recipe::Layered { tone, metal, noise } => {
                if tone.level > 0.0 {
                    lowest = lowest.min(tone.start_hz.min(tone.end_hz));
                }
                if metal.level > 0.0 {
                    lowest = lowest.min(METAL_FREQS_HZ[0]);
                }
                if noise.level > 0.0 {
                    lowest = lowest.min(if noise.hp_hz > 0.0 { noise.hp_hz } else { 100.0 });
                }
            }
            Recipe::Rim { resonators, .. } => {
                for r in *resonators {
                    lowest = lowest.min(r.hz as f32);
                }
            }
            Recipe::Cymbal { banks, noises, .. } => {
                for mode in banks.iter().flat_map(|bank| bank.modes) {
                    lowest = lowest.min(mode.0 as f32);
                }
                for noise in *noises {
                    lowest = lowest.min(noise.low_hz as f32);
                }
            }
        }
        lowest
    }
}

/// 乱数（xorshift32）。種が同じなら同じ列になる。
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        // 種から1段混ぜて、隣り合う種でも列が似ないようにする。0 は使えない。
        let mut z = seed.wrapping_add(0x9E37_79B9);
        z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
        z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
        z ^= z >> 16;
        Self(if z == 0 { 0x1234_5678 } else { z })
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// -1.0 以上 1.0 未満。
    pub fn next_signed(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }
}

/// 一次のローパスフィルタの係数。ハイパスにも使う（ローパスの出力を入力から引いた残りがハイパス）。
fn lp_coef(cutoff_hz: f32, sample_rate: u32) -> f32 {
    1.0 - (-std::f32::consts::TAU * cutoff_hz / sample_rate as f32).exp()
}

/// 変種ごとの乱数の種。音の番号と変種の番号だけから決まる固定値。
fn seed_for(sound_index: u32, variant: usize) -> u32 {
    sound_index.wrapping_mul(0x0001_0001).wrapping_add(variant as u32 + 1)
}

/// 末尾のフェード。最後のサンプルでちょうど 0 になる余弦カーブ（両端で傾きが 0）。
fn tail_fade(i: usize, len: usize, fade_len: usize) -> f32 {
    let remaining = (len - 1 - i) as f32;
    let ratio = (remaining / fade_len.max(1) as f32).clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * ratio).cos()
}

/// 1音・1変種の波形を合成する。波形の最大値は `spec.peak` に揃える。
pub fn synthesize(spec: &DrumSpec, sample_rate: u32, sound_index: u32, variant: usize) -> Vec<f32> {
    let (pitch, decay) = variant_scales(variant);
    synthesize_with(spec, sample_rate, seed_for(sound_index, variant), pitch, decay)
}

/// 乱数の種・高さの倍率・減衰の倍率を直接指定して合成する。
/// 種と高さ・減衰を切り離して検証できるよう、[`synthesize`] から分けてある。
fn synthesize_with(spec: &DrumSpec, sample_rate: u32, seed: u32, pitch: f32, decay: f32) -> Vec<f32> {
    let len = sample_count(spec.duration_sec, sample_rate);
    let (pitch64, decay64) = (f64::from(pitch), f64::from(decay));
    let modeled_len = sample_count(spec.duration_sec, MODELED_RATE);
    let mut samples = match &spec.recipe {
        Recipe::Layered { tone, metal, noise } => layered(tone, metal, noise, len, sample_rate, seed, pitch, decay),
        Recipe::Rim { resonators, click_level, click_decay_sec } => {
            let raw = rim(resonators, *click_level, *click_decay_sec, modeled_len, pitch64, decay64);
            resample(&raw, MODELED_RATE, sample_rate, len)
        }
        Recipe::Cymbal { banks, noises, drive } => {
            let raw = cymbal(banks, noises, modeled_len, seed, pitch64, decay64);
            let mut wave = resample(&raw, MODELED_RATE, sample_rate, len);
            // つぶすのは変換の後。先につぶすと、変換で山が高くなり、出力の周波数によって音量が変わる。
            if let Some(drive) = *drive {
                for x in &mut wave {
                    *x = (*x * drive).tanh();
                }
            }
            wave
        }
    };

    // 雑音や響きがいきなり始まる音は、先頭もなめらかにする。
    if !matches!(spec.recipe, Recipe::Layered { .. }) {
        fade_head(&mut samples, sample_rate);
    }

    // 末尾をなめらかに 0 へ落とし、最大値を `peak` に揃える。
    let fade_len = (spec.fade_out_sec * sample_rate as f32).round() as usize;
    for (i, s) in samples.iter_mut().enumerate() {
        *s *= tail_fade(i, len, fade_len);
    }
    let max = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    if max > 0.0 {
        let scale = spec.peak / max;
        for s in &mut samples {
            *s *= scale;
        }
    }
    samples
}

/// 長さ（秒）をサンプル数にする。
fn sample_count(duration_sec: f32, sample_rate: u32) -> usize {
    ((duration_sec * sample_rate as f32).ceil() as usize).max(2)
}

/// 音程・金属・ノイズの3成分を足した波形（[`Recipe::Layered`]）。
#[allow(clippy::too_many_arguments)]
fn layered(
    tone: &Tone,
    metal: &Metal,
    noise: &Noise,
    len: usize,
    sample_rate: u32,
    seed: u32,
    pitch: f32,
    decay: f32,
) -> Vec<f32> {
    let dt = 1.0 / sample_rate as f32;
    let mut rng = Rng::new(seed);

    let mut tone_phase = 0.0_f32;
    let mut metal_phase = [0.0_f32; 6];
    let metal_a = lp_coef(metal.hp_hz.max(1.0), sample_rate);
    let (mut metal_lp1, mut metal_lp2) = (0.0_f32, 0.0_f32);
    let noise_hp_a = lp_coef(noise.hp_hz.max(1.0), sample_rate);
    let noise_lp_a = lp_coef(noise.lp_hz.max(1.0), sample_rate);
    let (mut noise_hp_state, mut noise_lp_state) = (0.0_f32, 0.0_f32);

    let mut samples = Vec::with_capacity(len);
    for i in 0..len {
        let t = i as f32 * dt;
        let mut x = 0.0_f32;

        if tone.level > 0.0 {
            let freq = (tone.end_hz + (tone.start_hz - tone.end_hz) * (-t / tone.pitch_decay_sec).exp()) * pitch;
            tone_phase += freq * dt;
            let env = (-t / (tone.decay_sec * decay)).exp();
            x += tone.level * env * (std::f32::consts::TAU * tone_phase).sin();
        }

        if metal.level > 0.0 {
            let mut sum = 0.0_f32;
            for (phase, hz) in metal_phase.iter_mut().zip(METAL_FREQS_HZ) {
                *phase = (*phase + hz * pitch * dt).fract();
                sum += if *phase < 0.5 { 1.0 } else { -1.0 };
            }
            let mut m = sum / METAL_FREQS_HZ.len() as f32;
            metal_lp1 += metal_a * (m - metal_lp1);
            m -= metal_lp1;
            metal_lp2 += metal_a * (m - metal_lp2);
            m -= metal_lp2;
            x += metal.level * (-t / (metal.decay_sec * decay)).exp() * m;
        }

        if noise.level > 0.0 {
            // 乱数は毎サンプル必ず1つ進める（フィルタの有無で列がずれないように）。
            let mut n = rng.next_signed();
            if noise.hp_hz > 0.0 {
                noise_hp_state += noise_hp_a * (n - noise_hp_state);
                n -= noise_hp_state;
            }
            if noise.lp_hz > 0.0 {
                noise_lp_state += noise_lp_a * (n - noise_lp_state);
                n = noise_lp_state;
            }
            // 重ねる回数ぶんの減衰の和。最後の1回だけ長く伸びる。
            let mut env = 0.0_f32;
            for k in 0..noise.bursts {
                let start = k as f32 * noise.burst_gap_sec;
                if t >= start {
                    let d = if k + 1 == noise.bursts { noise.decay_sec } else { noise.burst_decay_sec };
                    env += (-(t - start) / (d * decay)).exp();
                }
            }
            x += noise.level * env * n;
        }

        samples.push(x);
    }
    samples
}

/// リム・クラッシュ・ライドを作る周波数。どの出力でも同じ音になるよう、ここで作ってから変換する。
/// 音を決めたときの周波数なので変えないこと（雑音の表 [`tables::RIM_CLICK`] もこの間隔で並んでいる）。
const MODELED_RATE: u32 = 48_000;

/// 出だしのノイズを防ぐ、先頭のなめらかな立ち上がり（秒）。
const HEAD_FADE_SEC: f32 = 0.0005;

/// リムの波形（[`Recipe::Rim`]）。雑音は変種でも同じものを使い、高さと減衰だけを変える。
fn rim(resonators: &[Resonator], click_level: f64, click_decay_sec: f64, len: usize, pitch: f64, decay: f64) -> Vec<f64> {
    // 叩いた瞬間の雑音。表より後ろは十分に減衰しているので無音とする。
    let mut click = vec![0.0; len];
    for (i, (out, noise)) in click.iter_mut().zip(tables::RIM_CLICK).enumerate() {
        *out = f64::from(noise) * (-(i as f64) / (click_decay_sec * decay * f64::from(MODELED_RATE))).exp();
    }

    let mut mix = vec![0.0; len];
    add_normalized(&mut mix, &click, click_level);
    for r in resonators {
        add_normalized(&mut mix, &resonate(&click, r.hz * pitch, r.decay_sec * decay), r.level);
    }
    mix
}

/// `wave` の最大値を 1 に揃え、`level` を掛けて `mix` に足す。
fn add_normalized(mix: &mut [f64], wave: &[f64], level: f64) {
    let max = wave.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
    if max > 0.0 {
        for (out, x) in mix.iter_mut().zip(wave) {
            *out += level * x / max;
        }
    }
}

/// `input` で鳴らした、高さ `hz` の共鳴（二次のバンドパス）。`decay_sec` 秒で 1/e に減る。
fn resonate(input: &[f64], hz: f64, decay_sec: f64) -> Vec<f64> {
    let rate = f64::from(MODELED_RATE);
    // 共鳴の幅（Hz）は 1 / (π × 減衰秒)。
    let gain = 1.0 / (1.0 + (1.0 / (decay_sec * rate)).tan());
    let section = Section {
        a1: -2.0 * gain * (std::f64::consts::TAU * hz / rate).cos(),
        a2: 2.0 * gain - 1.0,
    };
    let mut wave = input.to_vec();
    section.run(&mut wave);
    wave
}

/// クラッシュ・ライドの、つぶす前の波形（[`Recipe::Cymbal`]）。
fn cymbal(banks: &[ModeBank], noises: &[BandNoise], len: usize, seed: u32, pitch: f64, decay: f64) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    let mut mix = vec![0.0; len];
    for bank in banks {
        add_bank(&mut mix, bank, pitch, decay);
    }
    for noise in noises {
        add_band_noise(&mut mix, noise, &mut rng, decay);
    }
    mix
}

/// `sec` 秒で 1/e に減る減衰の、1サンプルあたりの倍率。
fn decay_step(sec: f64) -> f64 {
    (-1.0 / (sec * f64::from(MODELED_RATE))).exp()
}

/// 立ち上がりのカーブを順に返す。`attack_sec` が 0 なら常に 1。
fn attack_curve(attack_sec: f64) -> impl Iterator<Item = f64> {
    let step = if attack_sec > 0.0 { decay_step(attack_sec) } else { 0.0 };
    let mut rest = if attack_sec > 0.0 { 1.0 } else { 0.0 };
    std::iter::repeat_with(move || {
        let value = 1.0 - rest;
        rest *= step;
        value
    })
}

/// 響きの束を `mix` に足す。
fn add_bank(mix: &mut [f64], bank: &ModeBank, pitch: f64, decay: f64) {
    /// まとめて計算する本数。
    const LANES: usize = 8;

    let mut wave = vec![0.0; mix.len()];
    // 数百本×数万サンプルあるので、`sin` を毎回求めず、前の2つの値から掛け算で次の値を出す
    // （減衰するサイン波は y[n+1] = 2r·cos(w)·y[n] - r²·y[n-1] で進む）。
    for modes in bank.modes.chunks(LANES) {
        let (mut c1, mut c2) = ([0.0; LANES], [0.0; LANES]);
        let (mut now, mut before) = ([0.0; LANES], [0.0; LANES]);
        for (k, &(hz, level, decay_sec, phase)) in modes.iter().enumerate() {
            let w = std::f64::consts::TAU * hz * pitch / f64::from(MODELED_RATE);
            let r = decay_step(decay_sec * decay);
            c1[k] = 2.0 * r * w.cos();
            c2[k] = r * r;
            now[k] = level * phase.sin();
            before[k] = level * (phase - w).sin() / r;
        }
        for out in &mut wave {
            let mut sum = 0.0;
            let mut next = [0.0; LANES];
            for k in 0..LANES {
                sum += now[k];
                next[k] = c1[k] * now[k] - c2[k] * before[k];
            }
            before = now;
            now = next;
            *out += sum;
        }
    }

    // 立ち上がりを付け、先頭 0.1 秒の実効値を 1 に揃えて足す。
    for (x, attack) in wave.iter_mut().zip(attack_curve(bank.attack_sec)) {
        *x *= attack;
    }
    let scale = bank.level / rms(&wave[..wave.len().min(MODELED_RATE as usize / 10)]);
    for (out, x) in mix.iter_mut().zip(&wave) {
        *out += scale * x;
    }
}

/// 範囲を絞った雑音を `mix` に足す。
fn add_band_noise(mix: &mut [f64], noise: &BandNoise, rng: &mut Rng, decay: f64) {
    let mut wave: Vec<f64> = mix.iter().map(|_| f64::from(rng.next_signed())).collect();
    for section in band_pass(noise.low_hz, noise.high_hz) {
        section.run(&mut wave);
    }
    let mut level = noise.level / rms(&wave);
    let step = decay_step(noise.decay_sec * decay);
    for ((out, x), attack) in mix.iter_mut().zip(&wave).zip(attack_curve(noise.attack_sec)) {
        *out += level * attack * x;
        level *= step;
    }
}

/// 実効値。
fn rms(wave: &[f64]) -> f64 {
    (wave.iter().map(|x| x * x).sum::<f64>() / wave.len() as f64).sqrt()
}

/// 二次のバンドパスの1段。大きさは使う側で揃えるので、係数に含めない。
struct Section {
    a1: f64,
    a2: f64,
}

impl Section {
    /// `wave` をこの段に通した結果で置き換える。
    fn run(&self, wave: &mut [f64]) {
        let (mut s1, mut s2) = (0.0, 0.0);
        for x in wave {
            let y = *x + s1;
            s1 = s2 - self.a1 * y;
            s2 = -*x - self.a2 * y;
            *x = y;
        }
    }
}

/// `low_hz`〜`high_hz` を通すバターワース型のバンドパス（低い側・高い側とも二次）。
fn band_pass(low_hz: f64, high_hz: f64) -> [Section; 2] {
    let warp = |hz: f64| (std::f64::consts::PI * hz / f64::from(MODELED_RATE)).tan();
    let (low, high) = (warp(low_hz), warp(high_hz));
    let half_width = (high - low) / 2.0;

    // 二次のローパスの極 (-1+i)/√2 を、バンドパスの2つの極 p±√(p²-low·high) に移す。
    let (re, im) = (-half_width * std::f64::consts::FRAC_1_SQRT_2, half_width * std::f64::consts::FRAC_1_SQRT_2);
    let (sq_re, sq_im) = (re * re - im * im - low * high, 2.0 * re * im);
    let size = sq_re.hypot(sq_im);
    let root_re = ((size + sq_re) / 2.0).sqrt();
    let root_im = ((size - sq_re) / 2.0).sqrt().copysign(sq_im);

    [1.0, -1.0].map(|sign| {
        let (a, b) = (re + sign * root_re, im + sign * root_im);
        // アナログの極 s=a+bi を、デジタルの極 (1+s)/(1-s) に変える。
        let below = (1.0 - a) * (1.0 - a) + b * b;
        Section {
            a1: -2.0 * (1.0 - a * a - b * b) / below,
            a2: ((1.0 + a) * (1.0 + a) + b * b) / below,
        }
    })
}

/// 先頭 [`HEAD_FADE_SEC`] 秒を 0 からなめらかに立ち上げる。
fn fade_head(samples: &mut [f32], sample_rate: u32) {
    let fade_len = ((HEAD_FADE_SEC * sample_rate as f32).round() - 1.0).max(1.0);
    for (i, s) in samples.iter_mut().take(fade_len as usize).enumerate() {
        *s *= i as f32 / fade_len;
    }
}

/// 波形の周波数を `from` から `to` に変える（窓を掛けた sinc で補間する）。
///
/// 出力の半分以上の高さの成分は取り除く。残すと、別の高さの濁った音に化けて出る。
fn resample(wave: &[f64], from: u32, to: u32, len: usize) -> Vec<f32> {
    /// 補間に使う範囲（sinc の山の数。片側）。
    const LOBES: f64 = 16.0;

    if from == to {
        return wave.iter().map(|&x| x as f32).take(len).collect();
    }
    // 下げるときは、取り除く境目に少し余裕を持たせる。
    let cutoff = if to < from { 0.95 * f64::from(to) / f64::from(from) } else { 1.0 };
    let half = (LOBES / cutoff).ceil() as usize;

    // 補間の係数は、出力の位置と入力の位置のずれだけで決まり、`phases` 通りを繰り返す。
    let divisor = gcd(from, to);
    let (step, phases) = ((from / divisor) as usize, (to / divisor) as usize);
    let kernels: Vec<Vec<f64>> = (0..phases)
        .map(|phase| {
            let kernel: Vec<f64> = (0..2 * half)
                .map(|k| {
                    let distance = k as f64 + 1.0 - half as f64 - phase as f64 / phases as f64;
                    let x = std::f64::consts::PI * cutoff * distance;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    sinc * (0.5 + 0.5 * (std::f64::consts::PI * distance / half as f64).cos())
                })
                .collect();
            let sum: f64 = kernel.iter().sum();
            kernel.into_iter().map(|c| c / sum).collect()
        })
        .collect();

    // 端でも同じ計算で済むよう、前後に無音を足しておく。
    let mut padded = vec![0.0; wave.len() + 3 * half];
    padded[half..half + wave.len()].copy_from_slice(wave);
    (0..len)
        .map(|i| {
            let position = i * step;
            let start = (position / phases + 1).min(padded.len() - 2 * half);
            let input = &padded[start..start + 2 * half];
            input.iter().zip(&kernels[position % phases]).map(|(x, c)| x * c).sum::<f64>() as f32
        })
        .collect()
}

/// 最大公約数。
fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// 無料キット（808風）。10音×4変種を合成し、止め合いの組を付けて返す。
pub fn build_free_kit(sample_rate: u32) -> Kit {
    let mut kit = Kit::new();
    let kick_variants = (0..VARIANT_COUNT)
        .map(|v| {
            let (pitch, decay) = variant_scales(v);
            kick::synthesize_kick_variant(sample_rate, pitch, decay)
        })
        .collect();
    kit.add("kick", kick_variants, None).expect("合成したキックは空ではない");
    for (i, spec) in DRUM_SPECS.iter().enumerate() {
        let variants = (0..VARIANT_COUNT).map(|v| synthesize(spec, sample_rate, i as u32 + 1, v)).collect();
        kit.add(spec.name, variants, spec.choke_group).expect("合成した音は空ではない");
    }
    kit
}

/// 変種の選び方。直前に同じ音で鳴らした変種とは別の変種を選ぶ。
///
/// キー監視のスレッドから `&self` で呼ぶ（ロックなし）。音ごとに直前の変種を覚え、
/// 変種が2つ以上ある音では必ず別のものを返す。乱数の種は固定値なので、
/// 打鍵の列が同じなら選ばれる列も同じ。
pub struct VariantPicker {
    last: Vec<AtomicU8>,
    rng: AtomicU32,
}

/// 「まだ鳴らしていない」を表す値。
const NO_LAST_VARIANT: u8 = u8::MAX;

impl VariantPicker {
    pub fn new(sound_count: usize) -> Self {
        Self {
            last: (0..sound_count).map(|_| AtomicU8::new(NO_LAST_VARIANT)).collect(),
            rng: AtomicU32::new(Rng::new(0xD2_C1_AC).0),
        }
    }

    fn next_random(&self) -> u32 {
        let mut rng = Rng(self.rng.load(Ordering::Relaxed));
        let value = rng.next_u32();
        self.rng.store(rng.0, Ordering::Relaxed);
        value
    }

    /// 音 `sound`（変種が `count` 個）で次に鳴らす変種の番号。
    ///
    /// 単一のスレッド（キー監視のスレッド）から呼ぶ前提。原子的な値で持っているのは
    /// `&self` で呼べるようにするためで、複数スレッドから同時に呼ぶと同じ変種が続くことがある。
    pub fn pick(&self, sound: usize, count: usize) -> usize {
        debug_assert!(count <= u8::MAX as usize, "変種の数は u8 に収まる範囲");
        if count <= 1 {
            return 0;
        }
        let Some(last_cell) = self.last.get(sound) else {
            return 0;
        };
        let last = last_cell.load(Ordering::Relaxed);
        let picked = if usize::from(last) < count {
            // 直前の変種を除いた count-1 個から選ぶ。
            let r = self.next_random() as usize % (count - 1);
            if r >= usize::from(last) {
                r + 1
            } else {
                r
            }
        } else {
            self.next_random() as usize % count
        };
        last_cell.store(picked as u8, Ordering::Relaxed);
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voices::{PlayRequest, VoicePool};

    const SR: u32 = 48_000;

    /// テスト対象の全音。（名前, 全変種の波形, フェード秒, 最低周波数Hz, 止め合いの組）
    struct Rendered {
        name: &'static str,
        variants: Vec<Vec<f32>>,
        fade_out_sec: f32,
        lowest_hz: f32,
    }

    /// 製品と同じ `build_free_kit` の出力から、全音・全変種の波形を取り出す。
    /// テスト側で引くのは名前・フェード長・最低周波数だけ。
    fn all_rendered(sample_rate: u32) -> Vec<Rendered> {
        let kit = build_free_kit(sample_rate);
        let info: Vec<(&'static str, f32, f32)> = std::iter::once(("kick", kick::FADE_OUT_SEC, kick::LOWEST_FREQ_HZ))
            .chain(DRUM_SPECS.iter().map(|spec| (spec.name, spec.fade_out_sec, spec.lowest_hz())))
            .collect();
        info.into_iter()
            .map(|(name, fade_out_sec, lowest_hz)| {
                let index = kit.index_of(name).unwrap_or_else(|| panic!("{name} がキットに無い"));
                Rendered {
                    name,
                    variants: (0..kit.variant_count(index))
                        .map(|v| kit.variant_samples(index, v).expect("変種がある").to_vec())
                        .collect(),
                    fade_out_sec,
                    lowest_hz,
                }
            })
            .collect()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    /// 同じ値が連続する最長の長さ（振幅が `floor` を超える区間だけ数える）。頭打ちの検出。
    ///
    /// これは生成した波形側の確認。頭打ちの本丸は、複数の音が重なる出力段の混合テスト
    /// （`realistic_mix_does_not_stick_to_full_scale`）で見る。
    fn longest_flat_run(samples: &[f32], floor: f32) -> usize {
        let (mut run, mut longest) = (1usize, 1usize);
        for i in 1..samples.len() {
            if samples[i] == samples[i - 1] && samples[i].abs() > floor {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 1;
            }
        }
        longest
    }

    fn rms_diff(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len().min(b.len());
        (a[..n].iter().zip(&b[..n]).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / n as f32).sqrt()
    }

    fn rms(a: &[f32]) -> f32 {
        (a.iter().map(|x| x * x).sum::<f32>() / a.len() as f32).sqrt()
    }

    #[test]
    fn kit_has_the_ten_named_sounds_with_four_variants_each() {
        let kit = build_free_kit(SR);
        let names = ["kick", "snare", "hat_closed", "hat_open", "clap", "rim", "tom_low", "tom_high", "crash", "ride"];
        for name in names {
            let index = kit.index_of(name).unwrap_or_else(|| panic!("{name} がキットに無い"));
            assert_eq!(kit.variant_count(index), VARIANT_COUNT, "{name} の変種の数");
        }
        assert_eq!(kit.sound_count(), names.len());
    }

    #[test]
    fn synthesis_is_deterministic() {
        let a = all_rendered(SR);
        let b = all_rendered(SR);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.variants, y.variants, "{} が合成のたびに変わる", x.name);
        }
    }

    // 末尾が0に収束していて、打ち切られていないこと。
    // 1) 最後のサンプルが0。2) 最後の2msはほぼ無音。
    // 3) フェード開始の直前（10ms）の振幅がすでにピークの10%以下（鳴っている最中に断ち切っていない）。
    // 4) フェードの長さが最低音の1.5周期以上（波の途中で切れない）。
    #[test]
    fn every_sound_ends_at_zero_without_being_cut_off() {
        for sample_rate in [44_100, 48_000] {
            for r in all_rendered(sample_rate) {
                for (v, s) in r.variants.iter().enumerate() {
                    let tag = format!("{} 変種{v} @{sample_rate}Hz", r.name);
                    let pk = peak(s);
                    assert!(s.last().unwrap().abs() <= 1e-4, "{tag}: 最後のサンプルが0でない: {}", s.last().unwrap());
                    let last2ms = (sample_rate as usize * 2 / 1000).max(1);
                    let tail_peak = peak(&s[s.len() - last2ms..]);
                    assert!(tail_peak <= 0.01 * pk, "{tag}: 末尾2msがまだ鳴っている: {tail_peak} (peak {pk})");

                    let fade_len = (r.fade_out_sec * sample_rate as f32).round() as usize;
                    let before = s.len() - fade_len;
                    let ten_ms = sample_rate as usize / 100;
                    let level_before_fade = peak(&s[before.saturating_sub(ten_ms)..before]);
                    assert!(
                        level_before_fade <= 0.1 * pk,
                        "{tag}: フェード開始時点でまだ大きい（打ち切りに近い）: {level_before_fade} (peak {pk})"
                    );
                    assert!(
                        r.fade_out_sec * r.lowest_hz >= 1.5,
                        "{tag}: フェードが最低音{}Hzの1.5周期に足りない（{:.2}周期）",
                        r.lowest_hz,
                        r.fade_out_sec * r.lowest_hz
                    );
                }
            }
        }
    }

    // 頭打ちで平らになった区間が無く、ピークが狙いの大きさまで出ていること。
    // 「超えていない」だけでは、頭を切った波形も通ってしまう。
    // 実際に頭が潰れていれば、潰れた区間は同じ値が連続する。
    #[test]
    fn no_sound_is_flattened_and_peaks_reach_their_target() {
        let targets: Vec<(&str, f32)> = std::iter::once(("kick", KICK_PEAK))
            .chain(DRUM_SPECS.iter().map(|s| (s.name, s.peak)))
            .collect();
        for r in all_rendered(SR) {
            let target = targets.iter().find(|(n, _)| *n == r.name).unwrap().1;
            for (v, s) in r.variants.iter().enumerate() {
                let pk = peak(s);
                assert!(s.iter().all(|x| x.is_finite()), "{} 変種{v}: 非数がある", r.name);
                assert!((pk - target).abs() <= 0.01 * target, "{} 変種{v}: ピーク{pk}が狙い{target}と違う", r.name);
                let run = longest_flat_run(s, 0.01 * pk);
                assert!(run <= 2, "{} 変種{v}: 頭打ちと思われる連続同値が{run}個", r.name);
                // 出だし（最初の50ms）にもピークの半分以上の音が鳴っている＝出だしが欠けていない。
                let head = &s[..SR as usize / 20];
                assert!(peak(head) >= 0.5 * pk, "{} 変種{v}: 出だしが小さい（{} / peak {pk}）", r.name, peak(head));
            }
        }
    }

    // 同じ音の4変種が互いに一定以上違うこと（差の実効値が、音の実効値の一定割合以上）。
    // 変種を同一にすると差が0になって落ちる。
    #[test]
    fn variants_of_a_sound_differ_from_each_other() {
        // 実測の最小値（rms差/rms）は 0.50（kick）。余裕を見て 0.2。
        const MIN_RELATIVE_DIFF: f32 = 0.2;
        for r in all_rendered(SR) {
            for a in 0..VARIANT_COUNT {
                for b in (a + 1)..VARIANT_COUNT {
                    let diff = rms_diff(&r.variants[a], &r.variants[b]);
                    let level = rms(&r.variants[a]).max(rms(&r.variants[b]));
                    assert!(
                        diff >= MIN_RELATIVE_DIFF * level,
                        "{} の変種{a}と{b}が似すぎ: 差{diff:.4} / 実効値{level:.4}",
                        r.name
                    );
                }
            }
        }
    }

    // 乱数の種を固定して、高さ・減衰の振れだけで4変種が違うこと。
    // ノイズ系（snare・hat・clap）は、種が違うだけで上のテストを通ってしまうため、
    // 種を切り離した状態でも「高さ・減衰の振れ」が波形に効いていることをここで確かめる。
    // 振れ幅（`VARIANT_*_STEPS` / `*_SPREAD`）を 0 にすると差が0になって落ちる。
    #[test]
    fn pitch_and_decay_alone_make_the_variants_differ() {
        // 実測の最小は clap の 0.016（種のない音で減衰だけが効く）。下限はその約 6 割。
        const MIN_RELATIVE_DIFF: f32 = 0.01;
        type Render = Box<dyn Fn(usize) -> Vec<f32>>;
        let mut sounds: Vec<(&str, Render)> = vec![(
            "kick",
            Box::new(|v| {
                let (p, d) = variant_scales(v);
                kick::synthesize_kick_variant(SR, p, d)
            }),
        )];
        for spec in &DRUM_SPECS {
            sounds.push((
                spec.name,
                Box::new(move |v| {
                    let (p, d) = variant_scales(v);
                    synthesize_with(spec, SR, 12345, p, d)
                }),
            ));
        }
        for (name, render) in &sounds {
            let waves: Vec<Vec<f32>> = (0..VARIANT_COUNT).map(render).collect();
            for a in 0..VARIANT_COUNT {
                for b in (a + 1)..VARIANT_COUNT {
                    let diff = rms_diff(&waves[a], &waves[b]);
                    let level = rms(&waves[a]).max(rms(&waves[b]));
                    println!("[計測] {name} 変種{a}/{b} 種固定の相対差 {:.3}", diff / level);
                    assert!(
                        diff >= MIN_RELATIVE_DIFF * level,
                        "{name} の変種{a}と{b}が、種を固定すると似すぎ: 差{diff:.4} / 実効値{level:.4} = {:.3}",
                        diff / level
                    );
                }
            }
        }
    }

    /// 聞き比べで決めた音（#57）の測定値。48kHz のお手本を測ったもの。
    struct Reference {
        name: &'static str,
        duration_sec: f32,
        peak: f32,
        /// [`BAND_EDGES_HZ`] で区切った範囲が、音全体の強さに占める割合（%）。
        bands: [f64; 6],
        /// [`WINDOW_EDGES_MS`] で区切った区間の実効値（dB。最大振幅 1.0 が 0dB）。音が終わった後の区間は無い。
        levels_db: &'static [f32],
    }

    const BAND_EDGES_HZ: [f64; 7] = [0.0, 300.0, 1000.0, 3000.0, 6000.0, 10_000.0, f64::INFINITY];
    const WINDOW_EDGES_MS: [usize; 8] = [0, 5, 20, 50, 100, 300, 600, 1000];

    const REFERENCES: [Reference; 3] = [
        Reference {
            name: "rim",
            duration_sec: 0.25,
            peak: 0.43,
            bands: [0.0, 0.2, 88.2, 11.5, 0.1, 0.0],
            levels_db: &[-14.1, -17.0, -23.4, -34.0],
        },
        Reference {
            name: "crash",
            duration_sec: 1.5,
            peak: 0.37,
            bands: [0.0, 0.4, 11.7, 19.8, 25.5, 42.6],
            levels_db: &[-15.7, -15.7, -16.0, -17.0, -19.6, -25.1, -32.8],
        },
        Reference {
            name: "ride",
            duration_sec: 0.9,
            peak: 0.8,
            bands: [0.0, 0.2, 41.1, 36.9, 21.6, 0.2],
            levels_db: &[-12.5, -12.9, -14.4, -16.7, -24.3, -38.1],
        },
    ];

    fn variants_of(sample_rate: u32, name: &str) -> Vec<Vec<f32>> {
        all_rendered(sample_rate).into_iter().find(|r| r.name == name).expect("キットにある音").variants
    }

    /// 音全体の強さのうち、[`BAND_EDGES_HZ`] で区切った各範囲が占める割合（%）。
    fn band_shares(samples: &[f32], sample_rate: u32) -> [f64; 6] {
        // 後ろに無音を足して長さを2の累乗に揃え、周波数ごとの強さに分ける（FFT）。
        let len = samples.len().next_power_of_two();
        let mut re: Vec<f64> = samples.iter().map(|&x| f64::from(x)).collect();
        re.resize(len, 0.0);
        let mut im = vec![0.0; len];
        fft(&mut re, &mut im);

        let mut shares = [0.0; 6];
        for k in 0..=len / 2 {
            let hz = k as f64 * f64::from(sample_rate) / len as f64;
            let band = BAND_EDGES_HZ.iter().rposition(|&edge| hz >= edge).expect("0Hz 以上");
            shares[band] += re[k] * re[k] + im[k] * im[k];
        }
        let total: f64 = shares.iter().sum();
        shares.map(|x| 100.0 * x / total)
    }

    /// 高速フーリエ変換（長さは2の累乗）。結果で `re`・`im` を置き換える。
    fn fft(re: &mut [f64], im: &mut [f64]) {
        let len = re.len();
        // 番号のビットを逆順にした位置へ並べ替える。
        for i in 1..len {
            let j = i.reverse_bits() >> (usize::BITS - len.trailing_zeros());
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        // 短い変換を2つずつ合わせて、全体の長さまで広げる。
        let mut half = 1;
        while half < len {
            for k in 0..half {
                let (sin, cos) = (-std::f64::consts::PI * k as f64 / half as f64).sin_cos();
                for a in (k..len).step_by(2 * half) {
                    let b = a + half;
                    let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                    (re[b], im[b]) = (re[a] - x, im[a] - y);
                    (re[a], im[a]) = (re[a] + x, im[a] + y);
                }
            }
            half *= 2;
        }
    }

    // 決めた音の、時間ごとの大きさ・長さ・最大値がお手本どおりであること（どの出力の周波数でも、どの変種でも）。
    // 減衰・立ち上がり・成分の混ざり具合のどれかがずれると、どこかの区間で落ちる。
    #[test]
    fn decided_sounds_keep_the_reference_levels_over_time() {
        for sample_rate in [44_100, 48_000, 96_000] {
            for reference in &REFERENCES {
                for (v, s) in variants_of(sample_rate, reference.name).iter().enumerate() {
                    let tag = format!("{} 変種{v} @{sample_rate}Hz", reference.name);
                    assert_eq!(s.len(), (reference.duration_sec * sample_rate as f32).ceil() as usize, "{tag}: 長さ");
                    assert!((peak(s) - reference.peak).abs() <= 0.001, "{tag}: 最大値 {}", peak(s));
                    for (k, &expected) in reference.levels_db.iter().enumerate() {
                        let (from_ms, to_ms) = (WINDOW_EDGES_MS[k], WINDOW_EDGES_MS[k + 1]);
                        let at = |ms: usize| ms * sample_rate as usize / 1000;
                        let level = 20.0 * rms(&s[at(from_ms)..at(to_ms)]).log10();
                        println!("[計測] {tag} {from_ms}〜{to_ms}ms {level:.1}dB（お手本 {expected:.1}dB）");
                        // 最初の 5ms は雑音の並びで変わりやすいので、少し広く取る。
                        let tolerance = if k == 0 { 2.0 } else { 1.5 };
                        assert!(
                            (level - expected).abs() <= tolerance,
                            "{tag}: {from_ms}〜{to_ms}ms の大きさ {level:.1}dB がお手本 {expected:.1}dB から外れている"
                        );
                    }
                }
            }
        }
    }

    // 決めた音の音色（高さの範囲ごとの強さの割合）がお手本どおりであること。
    // ほかの変種は高さを変えてあり、範囲の境目をまたぐ響きがあるので、基準の変種0だけを見る。
    #[test]
    fn decided_sounds_keep_the_reference_tone_color() {
        for sample_rate in [44_100, 48_000, 96_000] {
            for reference in &REFERENCES {
                let shares = band_shares(&variants_of(sample_rate, reference.name)[0], sample_rate);
                println!("[計測] {} @{sample_rate}Hz 帯域の割合 {shares:.1?}（お手本 {:.1?}）", reference.name, reference.bands);
                for (share, expected) in shares.iter().zip(reference.bands) {
                    assert!(
                        (share - expected).abs() <= 3.0,
                        "{} @{sample_rate}Hz: 帯域の割合 {shares:.1?} がお手本 {:.1?} から外れている",
                        reference.name,
                        reference.bands
                    );
                }
            }
        }
    }

    // 出力の周波数が低い機器（16kHz で出せるのは 8kHz まで）で、出せない高さの響きが
    // 低い音に化けて混ざらないこと。化けると、6kHz より下の割合が 48kHz のときと変わる。
    #[test]
    fn low_rate_output_does_not_fold_high_tones_down() {
        for reference in &REFERENCES {
            let below_6k = |sample_rate: u32| {
                let shares = band_shares(&variants_of(sample_rate, reference.name)[0], sample_rate);
                let total: f64 = shares[..4].iter().sum();
                [0, 1, 2, 3].map(|k| 100.0 * shares[k] / total)
            };
            let (low, full) = (below_6k(16_000), below_6k(48_000));
            println!("[計測] {} 6kHz より下の内訳 16kHz {low:.1?} / 48kHz {full:.1?}", reference.name);
            for (a, b) in low.iter().zip(full) {
                assert!((a - b).abs() <= 1.0, "{}: 16kHz で音色が変わった {low:.1?} / {full:.1?}", reference.name);
            }
        }
    }

    // 変種の振れ幅が決めた範囲（高さ±1.5%・減衰±5%）に収まっていること。
    #[test]
    fn variant_spread_stays_within_the_designed_range() {
        for v in 0..VARIANT_COUNT {
            let (pitch, decay) = variant_scales(v);
            assert!((pitch - 1.0).abs() <= PITCH_SPREAD + 1e-6, "変種{v}の高さ倍率{pitch}");
            assert!((decay - 1.0).abs() <= DECAY_SPREAD + 1e-6, "変種{v}の減衰倍率{decay}");
        }
        // 4つの変種の高さ・減衰の組が互いに違う。
        for a in 0..VARIANT_COUNT {
            for b in (a + 1)..VARIANT_COUNT {
                assert_ne!(variant_scales(a), variant_scales(b), "変種{a}と{b}の振れが同じ");
            }
        }
    }

    // 直前と同じ変種が続かない（1000回）。全変種が使われること、音ごとに別々に覚えること。
    #[test]
    fn picker_never_repeats_the_previous_variant_in_a_thousand_picks() {
        let picker = VariantPicker::new(8);
        let mut last = [usize::MAX; 8];
        let mut seen = [[false; VARIANT_COUNT]; 8];
        let mut state = 7u32;
        for _ in 0..1000 {
            // 音はばらばらの順で叩く（ある音が連続する場合も、間に他の音が挟まる場合もある）。
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let sound = (state >> 24) as usize % 8;
            let v = picker.pick(sound, VARIANT_COUNT);
            assert!(v < VARIANT_COUNT);
            assert_ne!(v, last[sound], "音{sound}で同じ変種{v}が続いた");
            last[sound] = v;
            seen[sound][v] = true;
        }
        assert!(seen.iter().all(|s| s.iter().all(|&x| x)), "選ばれない変種がある: {seen:?}");
    }

    #[test]
    fn picker_with_a_single_variant_always_returns_zero() {
        let picker = VariantPicker::new(1);
        for _ in 0..10 {
            assert_eq!(picker.pick(0, 1), 0);
        }
    }

    // 止め合い: 閉じが開きを止める／開きどうしは新しい音が前を止める。
    // 閉じ・開きの名前は発音処理に出てこず、キットに付けた組だけで決まる。
    #[test]
    fn hats_share_a_choke_group_so_closed_stops_open_and_open_stops_open() {
        let kit = build_free_kit(SR);
        let (closed, open, snare) =
            (kit.index_of("hat_closed").unwrap(), kit.index_of("hat_open").unwrap(), kit.index_of("snare").unwrap());
        let fade = 240;
        let req = |s: usize| PlayRequest { sound: s as u16, variant: 0, volume: 1.0 };

        // 閉じが開きを止める: 5ms（フェード）後、開きの寄与は0。閉じだけが残る。
        let mut pool = VoicePool::new();
        pool.start(&kit, req(open), fade);
        for _ in 0..2000 {
            pool.mix_next_sample(&kit);
        }
        pool.start(&kit, req(closed), fade);
        for _ in 0..fade + 1 {
            pool.mix_next_sample(&kit);
        }
        assert_eq!(pool.active_count(), 1, "閉じが開きを止めていない");

        // 開きどうし: 新しい音が前の音を止める。
        let mut pool = VoicePool::new();
        pool.start(&kit, req(open), fade);
        for _ in 0..2000 {
            pool.mix_next_sample(&kit);
        }
        pool.start(&kit, req(open), fade);
        for _ in 0..fade + 1 {
            pool.mix_next_sample(&kit);
        }
        assert_eq!(pool.active_count(), 1, "開きどうしで前の音が止まっていない");

        // ハイハット以外（スネア）は止めない。
        let mut pool = VoicePool::new();
        pool.start(&kit, req(open), fade);
        pool.start(&kit, req(snare), fade);
        for _ in 0..fade + 1 {
            pool.mix_next_sample(&kit);
        }
        assert_eq!(pool.active_count(), 2, "スネアが開きハイハットを止めてしまった");
    }

    // クラッシュ・ライドは、それぞれ自分の組だけで止め合う。新しいクラッシュは前のクラッシュを止め、
    // ライドも同じ。クラッシュとライド、シンバルとハイハットは互いに止めない。
    #[test]
    fn crash_and_ride_each_choke_only_themselves() {
        let kit = build_free_kit(SR);
        let index = |name: &str| kit.index_of(name).unwrap_or_else(|| panic!("{name} がキットに無い"));
        let (crash, ride, open) = (index("crash"), index("ride"), index("hat_open"));
        let fade = 240;
        let req = |s: usize| PlayRequest { sound: s as u16, variant: 0, volume: 1.0 };
        let run = |first: usize, second: usize| {
            let mut pool = VoicePool::new();
            pool.start(&kit, req(first), fade);
            for _ in 0..2000 {
                pool.mix_next_sample(&kit);
            }
            pool.start(&kit, req(second), fade);
            for _ in 0..fade + 1 {
                pool.mix_next_sample(&kit);
            }
            pool.active_count()
        };

        assert_eq!(run(crash, crash), 1, "クラッシュどうしで前の音が止まっていない");
        assert_eq!(run(ride, ride), 1, "ライドどうしで前の音が止まっていない");
        for (a, b) in [(crash, ride), (ride, crash), (crash, open), (open, crash), (ride, open), (open, ride)] {
            assert_eq!(run(a, b), 2, "別の組の音を止めてしまった: {} → {}", kit_name(&kit, a), kit_name(&kit, b));
        }
        assert_ne!(CRASH_CHOKE_GROUP, HAT_CHOKE_GROUP);
        assert_ne!(RIDE_CHOKE_GROUP, HAT_CHOKE_GROUP);
        assert_ne!(CRASH_CHOKE_GROUP, RIDE_CHOKE_GROUP);
    }

    fn kit_name(kit: &Kit, index: usize) -> &'static str {
        ["kick", "snare", "hat_closed", "hat_open", "clap", "rim", "tom_low", "tom_high", "crash", "ride"]
            .into_iter()
            .find(|name| kit.index_of(name) == Some(index))
            .unwrap_or("?")
    }

    // 現実的な混合条件での頭打ちの張り付き割合。
    // 閉じハイハット、または最大値の大きいライドを30ms間隔で連打しつつ、キックとスネアも鳴らす（この3音の場面。
    // すべての音が同時に鳴る場面は実際の打鍵では起こらないので扱わない）。
    // 出力は audio.rs と同じ式（合算×VOICE_GAIN→tanh）。張り付き＝出力の絶対値が0.999以上。
    #[test]
    fn realistic_mix_does_not_stick_to_full_scale() {
        for repeated in ["hat_closed", "ride"] {
            let ratio = mixed_scene_stuck_ratio(SR, repeated);
            assert!(ratio.stuck < 0.001, "{repeated}: 頭打ちに張り付くサンプルの割合が高い: {:.3}%", ratio.stuck * 100.0);
            // 張り付き0%でも波形が潰れていないこと（出力の連続同値が無い）。
            assert!(ratio.flat_run <= 2, "{repeated}: 出力が頭打ちで平らになっている: {}個連続", ratio.flat_run);
        }
    }

    struct SceneResult {
        stuck: f32,
        pre_tanh_over_2: f32,
        out_peak: f32,
        flat_run: usize,
    }

    /// 音 `repeated` を連打しながらキックとスネアを重ねた場面の、頭打ちの度合い。
    fn mixed_scene_stuck_ratio(sample_rate: u32, repeated: &str) -> SceneResult {
        let kit = build_free_kit(sample_rate);
        let picker = VariantPicker::new(kit.sound_count());
        let mut pool = VoicePool::new();
        let (repeated, kick_i, snare) =
            (kit.index_of(repeated).unwrap(), kit.index_of("kick").unwrap(), kit.index_of("snare").unwrap());
        let fade = (sample_rate as f32 * 0.005).round() as u32;
        let interval = sample_rate as usize * 30 / 1000;
        let total = sample_rate as usize * 2;
        let gain = crate::audio::VOICE_GAIN;
        let (mut stuck, mut over2) = (0usize, 0usize);
        let mut out = Vec::with_capacity(total);
        for i in 0..total {
            // 連打する音は1秒間30ms間隔、キックとスネアは0.2秒に同時、0.6秒にもう一度。
            let hit = |s: usize, pool: &mut VoicePool| {
                let v = picker.pick(s, VARIANT_COUNT);
                pool.start(&kit, PlayRequest { sound: s as u16, variant: v as u8, volume: 1.0 }, fade);
            };
            if i % interval == 0 && i < sample_rate as usize {
                hit(repeated, &mut pool);
            }
            if i == sample_rate as usize / 5 || i == sample_rate as usize * 3 / 5 {
                hit(kick_i, &mut pool);
                hit(snare, &mut pool);
            }
            let sum = pool.mix_next_sample(&kit) * gain;
            if sum.abs() > 2.0 {
                over2 += 1;
            }
            let y = sum.tanh();
            if y.abs() >= 0.999 {
                stuck += 1;
            }
            out.push(y);
        }
        SceneResult {
            stuck: stuck as f32 / total as f32,
            pre_tanh_over_2: over2 as f32 / total as f32,
            out_peak: peak(&out),
            flat_run: longest_flat_run(&out, 0.01),
        }
    }

    // ---- 手動で実行する計測・書き出し（`cargo test -- --ignored --nocapture`） ----

    /// 起動時の合成にかかる時間と、増えたメモリ（波形バッファの合計サイズ）を表示する。
    #[test]
    #[ignore = "計測用。cargo test --release -- --ignored --nocapture measure_startup"]
    fn measure_startup_synthesis() {
        // プロセスの常駐メモリ（KB）。`ps` が無い環境では None。
        fn rss_kb() -> Option<u64> {
            let out = std::process::Command::new("ps")
                .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                .output()
                .ok()?;
            String::from_utf8(out.stdout).ok()?.trim().parse().ok()
        }
        for sample_rate in [44_100, 48_000, 96_000] {
            let rss_before = rss_kb();
            let start = std::time::Instant::now();
            let kit = build_free_kit(sample_rate);
            let elapsed = start.elapsed();
            let rss_after = rss_kb();
            let bytes: usize = (0..kit.sound_count()).map(|i| kit.buffer_bytes(i)).sum();
            println!(
                "[計測] {sample_rate}Hz: 合成 {:.1} ms / 波形バッファ {:.2} MB / 常駐メモリ増 {:?} KB",
                elapsed.as_secs_f64() * 1000.0,
                bytes as f64 / 1_048_576.0,
                rss_before.zip(rss_after).map(|(b, a)| a as i64 - b as i64)
            );
            drop(kit);
        }
    }

    #[test]
    #[ignore = "計測用。cargo test --release -- --ignored --nocapture measure_mixed_scene"]
    fn measure_mixed_scene() {
        for repeated in ["hat_closed", "ride"] {
            for sample_rate in [44_100, 48_000, 96_000] {
                let r = mixed_scene_stuck_ratio(sample_rate, repeated);
                println!(
                    "[計測] {repeated} {sample_rate}Hz 混合: 張り付き(|出力|>=0.999) {:.4}% / 合算x0.7が2超 {:.4}% / 出力ピーク {:.3} / 連続同値 {}",
                    r.stuck * 100.0,
                    r.pre_tanh_over_2 * 100.0,
                    r.out_peak,
                    r.flat_run
                );
            }
        }
    }

    /// 16bit PCM・モノラルの WAV にする。
    fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut b = Vec::with_capacity(44 + data_len as usize);
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // モノラル
        b.extend_from_slice(&sample_rate.to_le_bytes());
        b.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
        }
        b
    }

    #[test]
    fn wav_writer_produces_a_valid_header_and_quantized_samples() {
        let bytes = wav_bytes(&[0.0, 0.5, -0.5, 1.0], 48_000);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize, bytes.len() - 8);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);
        let pcm: Vec<i16> = bytes[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(pcm, vec![0, 16384, -16384, 32767]);
    }

    /// 10音×4変種=40個の WAV を書き出す（音声デバイス不要）。
    /// 出力先は環境変数 `DRUMCLACK_WAV_DIR`（無ければ `target/wav`）。
    /// 例: `DRUMCLACK_WAV_DIR=wav-out cargo test --release -- --ignored export_wavs`
    #[test]
    #[ignore = "WAV 書き出し用。CI の成果物で人が聞く"]
    fn export_wavs() {
        let dir = std::env::var("DRUMCLACK_WAV_DIR").unwrap_or_else(|_| "target/wav".to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let mut count = 0;
        for r in all_rendered(SR) {
            for (v, s) in r.variants.iter().enumerate() {
                let path = std::path::Path::new(&dir).join(format!("{}_v{}.wav", r.name, v + 1));
                std::fs::write(&path, wav_bytes(s, SR)).unwrap();
                count += 1;
            }
        }
        assert_eq!(count, 40);
        println!("[書き出し] {count} 個の WAV を {dir} に書きました");
    }
}
