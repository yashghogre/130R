//! Real-time synthesis and mixing of the engine, MGU-K whine, tyre scrub,
//! wind, road, kerb and rain voices.
//!
//! Every number here is a tuned mix or sound-design value (no measured
//! source); the manual listening check in `docs/sound.md` judges them.

use std::f64::consts::TAU;

use crate::state::{SoundSettings, SoundState, WeatherSound};

/// Rev limit of the 1.6 L V6 engine, rpm (matches the engine's rev limit).
pub const REV_LIMIT_RPM: f64 = 15_000.0;
/// Output bound of [`Synth::render`]: every sample is strictly inside
/// `(-MAX_OUTPUT, MAX_OUTPUT)` because the mix passes through a soft limiter
/// and then the master Volume (0..=1).
pub const MAX_OUTPUT: f32 = 1.0;

/// Firing events per crank revolution of a four-stroke V6: three cylinders
/// fire per revolution (six cylinders over two revolutions).
const FIRING_EVENTS_PER_REV: f64 = 3.0;
/// Engine harmonics mixed into the note (1st to 8th).
const HARMONICS: usize = 8;
/// Relative strength of each engine harmonic before load brightness.
const HARMONIC_GAINS: [f64; HARMONICS] = [1.0, 0.45, 0.28, 0.2, 0.16, 0.13, 0.11, 0.09];
/// Sum of `HARMONIC_GAINS`, used to keep the harmonic sum within -1..1.
const HARMONIC_NORM: f64 = 2.42;
/// Harmonic brightness at zero throttle (lift-off and idle are darker).
const ENGINE_IDLE_BRIGHTNESS: f64 = 0.22;
/// Engine amplitude share at zero throttle so idle and over-run stay audible.
const ENGINE_MIN_LOAD: f64 = 0.3;
/// Engine mix gain (tuned mix balance).
const ENGINE_GAIN: f64 = 0.55;

/// Band below the rev limit where the limiter cuts sparks, rpm (tuned).
const LIMITER_BAND_RPM: f64 = 120.0;
/// Rev limiter misfire rate, Hz (tuned: an audible 40 ms stutter).
const LIMITER_RATE_HZ: f64 = 25.0;
/// Share of the limiter period the engine fires, 0..=1 (tuned).
const LIMITER_OPEN_FRACTION: f64 = 0.55;
/// How much of the engine note the closed limiter gate removes, 0..=1.
const LIMITER_DEPTH: f64 = 0.8;

/// MGU-K rotor cycles per crank revolution (tuned so the whine sits about
/// 0.9-3.5 kHz across the rev range, clear of the engine's firing harmonics).
const MGUK_CYCLES_PER_REV: f64 = 14.0;
/// Whine level while Overtake Mode is active (below full Boost).
const OVERTAKE_WHINE_LEVEL: f64 = 0.62;
/// MGU-K whine mix gain (tuned mix balance).
const WHINE_GAIN: f64 = 0.13;
/// Second-harmonic share of the whine tone.
const WHINE_SECOND_HARMONIC: f64 = 0.2;

/// Tyre scrub mix gain (tuned mix balance).
const SCRUB_GAIN: f64 = 0.5;
/// Spin scrub noise band centre and sharpness (tuned: harsh scrub).
const SPIN_BAND_HZ: f64 = 1_600.0;
const SPIN_BAND_Q: f64 = 1.2;
/// Lock-up scrub noise band centre and sharpness (tuned: lower chatter).
const LOCK_BAND_HZ: f64 = 750.0;
const LOCK_BAND_Q: f64 = 2.0;
/// Lock-up squeal tone, Hz (tuned).
const SQUEAL_HZ: f64 = 1_150.0;

/// Speed where wind, road and kerb voices reach full level, km/h (tuned).
const FULL_SPEED_KMH: f64 = 340.0;
/// Wind mix gain, band centre and sharpness (tuned mix balance).
const WIND_GAIN: f64 = 0.5;
const WIND_BAND_HZ: f64 = 700.0;
const WIND_BAND_Q: f64 = 0.7;
/// Road rumble mix gain, band centre and sharpness (tuned mix balance).
const ROAD_GAIN: f64 = 0.4;
const ROAD_BAND_HZ: f64 = 90.0;
const ROAD_BAND_Q: f64 = 0.8;
/// Kerb rumble mix gain, band centre and sharpness (tuned mix balance).
const KERB_GAIN: f64 = 0.7;
const KERB_BAND_HZ: f64 = 110.0;
const KERB_BAND_Q: f64 = 1.2;
/// Kerb rumble reaches full level at this speed, km/h (tuned).
const KERB_FULL_SPEED_KMH: f64 = 180.0;
/// Kerb ridge modulation frequency: base and per km/h, Hz (tuned so ridges
/// hammer faster as the car speeds up).
const KERB_RIDGE_BASE_HZ: f64 = 15.0;
const KERB_RIDGE_PER_KMH: f64 = 0.3;

/// Rain hiss mix gain, band centre and sharpness (tuned mix balance).
const RAIN_GAIN: f64 = 0.2;
const RAIN_BAND_HZ: f64 = 5_200.0;
const RAIN_BAND_Q: f64 = 0.5;
/// Rain level in Light rain and Heavy rain, relative to full gain.
const LIGHT_RAIN_LEVEL: f64 = 0.4;

/// Over-run crackle: throttle must be below this, rpm above the floor, and
/// the car in gear (tuned).
const OVERRUN_MAX_THROTTLE: f64 = 0.08;
const OVERRUN_MIN_RPM: f64 = 6_500.0;
/// Over-run crackle mix gain, gap range and burst decay time (tuned).
const CRACKLE_GAIN: f64 = 0.3;
const CRACKLE_MIN_GAP_S: f64 = 0.025;
const CRACKLE_MAX_GAP_S: f64 = 0.08;
const CRACKLE_DECAY_TAU_S: f64 = 0.0025;

/// Master Volume fade time constant, s (about 0.2 s to exact silence).
const MASTER_FADE_TAU_S: f64 = 0.02;
/// Below this master gain a silent output snaps to exact zero, -80 dB.
const SILENCE_FLOOR: f64 = 1e-4;
/// Control smoothing times, s (pitch, load, levels, limiter edges).
const RPM_TAU_S: f64 = 0.02;
const THROTTLE_TAU_S: f64 = 0.03;
const CUT_TAU_S: f64 = 0.004;
const GATE_TAU_S: f64 = 0.0015;
const LEVEL_TAU_S: f64 = 0.02;
const SLOW_TAU_S: f64 = 0.08;
/// Start of the synth's own noise generator (audio never touches the sim's RNG).
const NOISE_SEED: u64 = 0x0130_2026_5eed_0001;

/// Firing frequency of the four-stroke V6 at `rpm`, Hz: three firing events
/// per crank revolution, clamped to 0..=15000 rpm.
pub fn engine_firing_hz(rpm: f64) -> f64 {
    if !rpm.is_finite() {
        return 0.0;
    }
    rpm.clamp(0.0, REV_LIMIT_RPM) / 60.0 * FIRING_EVENTS_PER_REV
}

/// MGU-K electric whine frequency at `rpm`, Hz; tracks crank speed so the
/// whine rises with the engine note.
pub fn mguk_whine_hz(rpm: f64) -> f64 {
    if !rpm.is_finite() {
        return 0.0;
    }
    rpm.clamp(0.0, REV_LIMIT_RPM) / 60.0 * MGUK_CYCLES_PER_REV
}

/// Procedural synthesizer. It owns every oscillator phase, filter state,
/// smoothed gain and its own noise generator, so splitting the output into
/// buffers of any size gives the same continuous signal.
#[derive(Debug, Clone)]
pub struct Synth {
    sample_rate: f64,
    rpm: f64,
    throttle: f64,
    firing_phase: f64,
    whine_phase: f64,
    squeal_phase: f64,
    ridge_phase: f64,
    limiter_phase: f64,
    master: f64,
    engine_cut: f64,
    limiter_amount: f64,
    limiter_gate: f64,
    whine_level: f64,
    spin_level: f64,
    lock_level: f64,
    wind_level: f64,
    road_level: f64,
    kerb_level: f64,
    rain_level: f64,
    wind_band: BandPass,
    road_band: BandPass,
    kerb_band: BandPass,
    rain_band: BandPass,
    spin_band: BandPass,
    lock_band: BandPass,
    crackle_timer: f64,
    crackle_env: f64,
    crackle_decay: f64,
    rng: u64,
    rpm_coeff: f64,
    throttle_coeff: f64,
    master_coeff: f64,
    cut_coeff: f64,
    gate_coeff: f64,
    level_coeff: f64,
    slow_coeff: f64,
    last: SoundState,
}

impl Synth {
    /// Creates a synth that renders at `sample_rate` Hz (clamped to at least
    /// 8000 Hz so every voice stays below Nyquist).
    pub fn new(sample_rate: u32) -> Self {
        let sr = f64::from(sample_rate.max(8_000));
        let coeff = |tau_s: f64| 1.0 - (-1.0 / (tau_s * sr)).exp();
        Self {
            sample_rate: sr,
            rpm: 0.0,
            throttle: 0.0,
            firing_phase: 0.0,
            whine_phase: 0.0,
            squeal_phase: 0.0,
            ridge_phase: 0.0,
            limiter_phase: 0.0,
            master: 0.0,
            engine_cut: 1.0,
            limiter_amount: 0.0,
            limiter_gate: 1.0,
            whine_level: 0.0,
            spin_level: 0.0,
            lock_level: 0.0,
            wind_level: 0.0,
            road_level: 0.0,
            kerb_level: 0.0,
            rain_level: 0.0,
            wind_band: BandPass::new(WIND_BAND_HZ, WIND_BAND_Q, sr),
            road_band: BandPass::new(ROAD_BAND_HZ, ROAD_BAND_Q, sr),
            kerb_band: BandPass::new(KERB_BAND_HZ, KERB_BAND_Q, sr),
            rain_band: BandPass::new(RAIN_BAND_HZ, RAIN_BAND_Q, sr),
            spin_band: BandPass::new(SPIN_BAND_HZ, SPIN_BAND_Q, sr),
            lock_band: BandPass::new(LOCK_BAND_HZ, LOCK_BAND_Q, sr),
            crackle_timer: 0.0,
            crackle_env: 0.0,
            crackle_decay: (-1.0 / (CRACKLE_DECAY_TAU_S * sr)).exp(),
            rng: NOISE_SEED,
            rpm_coeff: coeff(RPM_TAU_S),
            throttle_coeff: coeff(THROTTLE_TAU_S),
            master_coeff: coeff(MASTER_FADE_TAU_S),
            cut_coeff: coeff(CUT_TAU_S),
            gate_coeff: coeff(GATE_TAU_S),
            level_coeff: coeff(LEVEL_TAU_S),
            slow_coeff: coeff(SLOW_TAU_S),
            last: SoundState::default(),
        }
    }

    /// Replaces `out` with the next mono samples at the device sample rate.
    ///
    /// `state` is the latest snapshot view: `None` fades to silence. Sound
    /// off, Volume 0 and a paused state also fade to exact silence; resuming
    /// restores the live sound from the same oscillator phases. Every sample
    /// stays inside `(-MAX_OUTPUT, MAX_OUTPUT)`.
    pub fn render(&mut self, state: Option<&SoundState>, settings: SoundSettings, out: &mut [f32]) {
        let inv_sr = 1.0 / self.sample_rate;
        let volume = f64::from(settings.volume_pct.min(100)) / 100.0;
        for slot in out.iter_mut() {
            let live = match state {
                Some(snapshot) => {
                    self.last = *snapshot;
                    settings.sound_on && volume > 0.0 && !snapshot.paused
                }
                None => false,
            };
            let master_target = if live { volume } else { 0.0 };
            self.master += (master_target - self.master) * self.master_coeff;
            if master_target == 0.0 && self.master < SILENCE_FLOOR {
                self.master = 0.0;
                *slot = 0.0;
                continue;
            }
            let sample = self.next_sample(self.last, inv_sr);
            *slot = (sample.tanh() * self.master) as f32;
        }
    }

    fn next_sample(&mut self, st: SoundState, inv_sr: f64) -> f64 {
        let target_rpm = finite_or_zero(st.rpm).clamp(0.0, REV_LIMIT_RPM);
        self.rpm += (target_rpm - self.rpm) * self.rpm_coeff;
        let target_throttle = finite_or_zero(st.throttle).clamp(0.0, 1.0);
        self.throttle += (target_throttle - self.throttle) * self.throttle_coeff;
        let speed_kmh = finite_or_zero(st.speed_kmh).clamp(0.0, FULL_SPEED_KMH);
        let kerb_contact = finite_or_zero(st.kerb_contact).clamp(0.0, 1.0);

        // Engine: four-stroke V6 firing frequency with load-bright harmonics,
        // a fast shift cut and the rev limiter's misfire stutter.
        let firing_hz = engine_firing_hz(self.rpm);
        self.firing_phase = (self.firing_phase + firing_hz * inv_sr).fract();
        let theta = TAU * self.firing_phase;
        let brightness = ENGINE_IDLE_BRIGHTNESS + (1.0 - ENGINE_IDLE_BRIGHTNESS) * self.throttle;
        let mut wave = 0.0;
        let mut brightness_power = 1.0;
        for (index, &gain) in HARMONIC_GAINS.iter().enumerate() {
            let harmonic = index + 1;
            if harmonic > 1 {
                brightness_power *= brightness;
            }
            if firing_hz * harmonic as f64 >= self.sample_rate * 0.45 {
                break;
            }
            wave += gain * brightness_power * (theta * harmonic as f64).sin();
        }
        wave /= HARMONIC_NORM;

        let cut_target = if st.shift_cut { 0.0 } else { 1.0 };
        self.engine_cut += (cut_target - self.engine_cut) * self.cut_coeff;
        let limiter_target = if self.rpm >= REV_LIMIT_RPM - LIMITER_BAND_RPM {
            1.0
        } else {
            0.0
        };
        self.limiter_amount += (limiter_target - self.limiter_amount) * self.level_coeff;
        self.limiter_phase = (self.limiter_phase + LIMITER_RATE_HZ * inv_sr).fract();
        let limiter_open = if self.limiter_phase < LIMITER_OPEN_FRACTION {
            1.0
        } else {
            0.0
        };
        self.limiter_gate += (limiter_open - self.limiter_gate) * self.gate_coeff;
        let limiter_depth = LIMITER_DEPTH * self.limiter_amount * (1.0 - self.limiter_gate);
        let engine_load = ENGINE_MIN_LOAD + (1.0 - ENGINE_MIN_LOAD) * self.throttle;
        let engine = wave * ENGINE_GAIN * engine_load * self.engine_cut * (1.0 - limiter_depth);

        // MGU-K electric whine on Boost and Overtake Mode.
        let whine_target = if st.boost_active {
            1.0
        } else if st.overtake_active {
            OVERTAKE_WHINE_LEVEL
        } else {
            0.0
        };
        self.whine_level += (whine_target - self.whine_level) * self.level_coeff;
        let whine_hz = mguk_whine_hz(self.rpm);
        self.whine_phase = (self.whine_phase + whine_hz * inv_sr).fract();
        let whine_theta = TAU * self.whine_phase;
        let whine_wave = whine_theta.sin() + WHINE_SECOND_HARMONIC * (2.0 * whine_theta).sin();
        let mut mix = engine + whine_wave * WHINE_GAIN * self.whine_level;

        let noise_a = self.next_noise();
        let noise_b = self.next_noise();
        let noise_c = self.next_noise();

        // Tyre scrub on wheelspin and lock-up.
        let spin_target = if st.wheelspin { 1.0 } else { 0.0 };
        let lock_target = if st.front_lock || st.rear_lock {
            1.0
        } else {
            0.0
        };
        self.spin_level += (spin_target - self.spin_level) * self.level_coeff;
        self.lock_level += (lock_target - self.lock_level) * self.level_coeff;
        let spin_noise = self.spin_band.process(noise_a);
        let lock_noise = self.lock_band.process(noise_b);
        self.squeal_phase = (self.squeal_phase + SQUEAL_HZ * inv_sr).fract();
        let squeal = (TAU * self.squeal_phase).sin();
        mix += SCRUB_GAIN
            * (self.spin_level * spin_noise
                + self.lock_level * (0.75 * lock_noise + 0.45 * squeal));

        // Wind and road noise rise with speed.
        let speed_fraction = (speed_kmh / FULL_SPEED_KMH).clamp(0.0, 1.0);
        self.wind_level += (speed_fraction * speed_fraction - self.wind_level) * self.slow_coeff;
        self.road_level += (speed_fraction - self.road_level) * self.slow_coeff;
        mix += WIND_GAIN * self.wind_level * self.wind_band.process(noise_c);
        mix += ROAD_GAIN * self.road_level * self.road_band.process(noise_a);

        // Kerb rumble: low noise hammered by ridges whose rate rises with speed.
        let kerb_target = kerb_contact * (speed_kmh / KERB_FULL_SPEED_KMH).clamp(0.0, 1.0);
        self.kerb_level += (kerb_target - self.kerb_level) * self.level_coeff;
        let ridge_hz = KERB_RIDGE_BASE_HZ + KERB_RIDGE_PER_KMH * speed_kmh;
        self.ridge_phase = (self.ridge_phase + ridge_hz * inv_sr).fract();
        let ridge = 0.35 + 0.65 * (0.5 + 0.5 * (TAU * self.ridge_phase).sin());
        mix += KERB_GAIN * self.kerb_level * ridge * self.kerb_band.process(noise_b);

        // Rain hiss in Light rain and Heavy rain.
        let rain_target = match st.weather {
            WeatherSound::Dry => 0.0,
            WeatherSound::LightRain => LIGHT_RAIN_LEVEL,
            WeatherSound::HeavyRain => 1.0,
        };
        self.rain_level += (rain_target - self.rain_level) * self.slow_coeff;
        mix += RAIN_GAIN * self.rain_level * self.rain_band.process(noise_c);

        // Over-run crackle: sparse decaying noise pops on lift-off at high rpm.
        let overrun = self.throttle < OVERRUN_MAX_THROTTLE
            && self.rpm > OVERRUN_MIN_RPM
            && st.gear != 0
            && !st.shift_cut;
        if overrun {
            self.crackle_timer -= inv_sr;
            if self.crackle_timer <= 0.0 {
                let size = 0.5 + 0.5 * (self.next_noise() * 0.5 + 0.5);
                self.crackle_env = self.crackle_env.max(size);
                let position = self.next_noise() * 0.5 + 0.5;
                self.crackle_timer =
                    CRACKLE_MIN_GAP_S + position * (CRACKLE_MAX_GAP_S - CRACKLE_MIN_GAP_S);
            }
        } else {
            self.crackle_timer = 0.0;
        }
        if self.crackle_env > 0.0 {
            let burst = self.next_noise() * self.crackle_env;
            mix += CRACKLE_GAIN * burst * (0.4 + 0.6 * self.rpm / REV_LIMIT_RPM);
            self.crackle_env *= self.crackle_decay;
            if self.crackle_env < 1e-4 {
                self.crackle_env = 0.0;
            }
        }
        mix
    }

    /// Uniform noise in -1..1 from the synth's own xorshift64 generator.
    fn next_noise(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        let unit = (x >> 11) as f64 / 9_007_199_254_740_992.0;
        unit * 2.0 - 1.0
    }
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// Two-pole band-pass biquad (transposed direct form II, unity peak gain).
#[derive(Debug, Clone, Copy, Default)]
struct BandPass {
    b0: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    s1: f64,
    s2: f64,
}

impl BandPass {
    fn new(freq_hz: f64, q: f64, sample_rate: f64) -> Self {
        let fc = freq_hz.clamp(10.0, sample_rate * 0.45);
        let omega = TAU * fc / sample_rate;
        let alpha = omega.sin() / (2.0 * q.max(0.1));
        let cos = omega.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b2: -alpha / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            s1: 0.0,
            s2: 0.0,
        }
    }

    fn process(&mut self, input: f64) -> f64 {
        let output = self.b0 * input + self.s1;
        self.s1 = -self.a1 * output + self.s2;
        self.s2 = self.b2 * input - self.a2 * output;
        output
    }
}
