//! The speech library: sherpa-onnx, through its C API.
//!
//! The library is not linked: it comes with the model when an owner turns
//! dictation on, so its functions are looked up by name. The structs below
//! follow `c-api.h` of the version in `VERSION` exactly; another version can
//! have other fields, so a library of another version is refused.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_float, c_int, c_void};
use std::path::Path;

use ether_os::Os;
use libloading::Library;
use serde::Deserialize;

use crate::segment::{PAUSE, SHORTEST, WINDOW};
use crate::{Engine, Listener, RATE, Word};

/// The version of the library that this code speaks to.
pub const VERSION: &str = "2.0.4";

/// The files of the library that must be in the folder, the one that the
/// others need first.
pub fn libraries(os: Os) -> &'static [&'static str] {
    match os {
        Os::Windows => &["onnxruntime.dll", "sherpa-onnx-c-api.dll"],
        Os::Macos => &["libonnxruntime.dylib", "libsherpa-onnx-c-api.dylib"],
        Os::Linux => &["libonnxruntime.so", "libsherpa-onnx-c-api.so"],
    }
}

/// The files of the model.
pub const MODEL: &[&str] = &[
    "encoder.int8.onnx",
    "encoder.int8.weights",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];

/// The file of the model that hears whether somebody speaks.
pub const LISTENER: &str = "silero_vad.onnx";

type Str = *const c_char;

/// `SherpaOnnxOfflineModelConfig`, with the parts that Ether does not use as
/// blocks of the same size and alignment.
#[repr(C)]
struct ModelConfig {
    encoder: Str,
    decoder: Str,
    joiner: Str,
    /// paraformer, nemo_ctc
    _a: [Str; 2],
    /// whisper: 4 strings, 3 numbers
    _whisper: Mixed<4, 3>,
    /// tdnn
    _tdnn: Str,
    tokens: Str,
    num_threads: c_int,
    debug: c_int,
    provider: Str,
    model_type: Str,
    /// modeling_unit, bpe_vocab, telespeech_ctc
    _b: [Str; 3],
    /// sense_voice: 2 strings, 1 number
    _sense_voice: Mixed<2, 1>,
    /// moonshine (5), fire_red_asr (2), dolphin, zipformer_ctc
    _c: [Str; 9],
    /// canary: 4 strings, 1 number
    _canary: Mixed<4, 1>,
    /// wenet_ctc, omnilingual, medasr
    _d: [Str; 3],
    /// funasr_nano: 6 strings, 4 numbers, 1 string, 1 number, 1 string
    _funasr: Mixed<6, 4>,
    _funasr2: Mixed<1, 1>,
    _funasr3: Str,
    /// fire_red_asr_ctc
    _e: Str,
    /// qwen3_asr: 4 strings, 5 numbers, 1 string
    _qwen3: Mixed<4, 5>,
    _qwen3b: Str,
    /// cohere_transcribe: 3 strings, 2 numbers
    _cohere: Mixed<3, 2>,
    /// w2v_bert_ctc, kaldi
    _f: [Str; 2],
}

/// Strings, then numbers of 4 bytes.
#[repr(C)]
struct Mixed<const S: usize, const N: usize> {
    strings: [Str; S],
    numbers: [c_int; N],
}

/// `SherpaOnnxOfflineRecognizerConfig`
#[repr(C)]
struct RecognizerConfig {
    sample_rate: c_int,
    feature_dim: c_int,
    model: ModelConfig,
    /// lm_config
    _lm: Mixed<1, 1>,
    decoding_method: Str,
    max_active_paths: c_int,
    _hotwords_file: Str,
    _hotwords_score: c_float,
    /// rule_fsts, rule_fars
    _rules: [Str; 2],
    _blank_penalty: c_float,
    /// hr
    _hr: [Str; 3],
    /// ctc_fst_decoder_config
    _fst: Mixed<1, 1>,
}

/// `SherpaOnnxSileroVadModelConfig` and `SherpaOnnxTenVadModelConfig`
#[repr(C)]
struct VadModel {
    model: Str,
    threshold: c_float,
    min_silence: c_float,
    min_speech: c_float,
    window: c_int,
    max_speech: c_float,
}

/// `SherpaOnnxVadModelConfig`
#[repr(C)]
struct VadConfig {
    silero: VadModel,
    sample_rate: c_int,
    num_threads: c_int,
    provider: Str,
    debug: c_int,
    ten: VadModel,
}

type Handle = *const c_void;

/// The functions of the library. The library stays loaded until the process
/// ends, so they do not outlive it.
#[derive(Clone, Copy)]
struct Api {
    recognizer: unsafe extern "C" fn(*const RecognizerConfig) -> Handle,
    stream: unsafe extern "C" fn(Handle) -> Handle,
    stream_free: unsafe extern "C" fn(Handle),
    stream_audio: unsafe extern "C" fn(Handle, c_int, *const c_float, c_int),
    decode: unsafe extern "C" fn(Handle, Handle),
    json: unsafe extern "C" fn(Handle) -> Str,
    json_free: unsafe extern "C" fn(Str),
    vad: unsafe extern "C" fn(*const VadConfig, c_float) -> Handle,
    vad_free: unsafe extern "C" fn(Handle),
    vad_audio: unsafe extern "C" fn(Handle, *const c_float, c_int),
    vad_speech: unsafe extern "C" fn(Handle) -> c_int,
    vad_flush: unsafe extern "C" fn(Handle),
    vad_clear: unsafe extern "C" fn(Handle),
}

fn load(dir: &Path) -> Result<Api, String> {
    let mut last = None;
    for name in libraries(Os::current()) {
        let path = dir.join(name);
        // SAFETY: the node checked the archive of this file against a pinned
        // SHA-256. The first library is loaded by its full path, so that the
        // second one does not find another file of that name on the system.
        let lib = unsafe { Library::new(&path) }.map_err(|e| format!("{name}: {e}"))?;
        // It stays loaded.
        last = Some(&*Box::leak(Box::new(lib)));
    }
    let lib = last.ok_or("no library")?;
    macro_rules! f {
        ($name:literal) => {
            // SAFETY: the types of the fields of `Api` follow `c-api.h`.
            *unsafe { lib.get(concat!("SherpaOnnx", $name, "\0").as_bytes()) }
                .map_err(|e| format!("{}: {e}", $name))?
        };
    }
    let version: unsafe extern "C" fn() -> Str = f!("GetVersionStr");
    // SAFETY: the function takes nothing and gives a static string.
    let version = unsafe { CStr::from_ptr(version()) }.to_string_lossy();
    if version.trim_start_matches('v') != VERSION {
        return Err(format!("the library is {version}, not {VERSION}"));
    }
    Ok(Api {
        recognizer: f!("CreateOfflineRecognizer"),
        stream: f!("CreateOfflineStream"),
        stream_free: f!("DestroyOfflineStream"),
        stream_audio: f!("AcceptWaveformOffline"),
        decode: f!("DecodeOfflineStream"),
        json: f!("GetOfflineStreamResultAsJson"),
        json_free: f!("DestroyOfflineStreamResultJson"),
        vad: f!("CreateVoiceActivityDetector"),
        vad_free: f!("DestroyVoiceActivityDetector"),
        vad_audio: f!("VoiceActivityDetectorAcceptWaveform"),
        vad_speech: f!("VoiceActivityDetectorDetected"),
        vad_flush: f!("VoiceActivityDetectorFlush"),
        vad_clear: f!("VoiceActivityDetectorClear"),
    })
}

pub struct Sherpa {
    api: Api,
    recognizer: Handle,
    listener: CString,
}

fn path(dir: &Path, name: &str) -> Result<CString, String> {
    let p = dir.join(name);
    if !p.is_file() {
        return Err(format!("{name} is missing"));
    }
    let p = p.to_str().ok_or("the path of the model is not text")?;
    CString::new(p).map_err(|e| e.to_string())
}

fn floats(audio: &[i16]) -> Vec<f32> {
    audio.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

impl Sherpa {
    /// Loads the library and the model from one folder. The model works with
    /// `threads` threads.
    pub fn load(dir: &Path, threads: usize) -> Result<Sherpa, String> {
        let api = load(dir)?;
        let [encoder, decoder, joiner, tokens] =
            [MODEL[0], MODEL[2], MODEL[3], MODEL[4]].map(|f| path(dir, f));
        let (encoder, decoder, joiner, tokens) = (encoder?, decoder?, joiner?, tokens?);
        // SAFETY: a struct of numbers and pointers: all zero is a value, and
        // it means "not used" to the library.
        let mut c: RecognizerConfig = unsafe { std::mem::zeroed() };
        c.sample_rate = RATE as c_int;
        c.feature_dim = 80;
        c.model.encoder = encoder.as_ptr();
        c.model.decoder = decoder.as_ptr();
        c.model.joiner = joiner.as_ptr();
        c.model.tokens = tokens.as_ptr();
        c.model.num_threads = threads as c_int;
        c.model.provider = c"cpu".as_ptr();
        c.model.model_type = c"nemo_transducer".as_ptr();
        c.decoding_method = c"greedy_search".as_ptr();
        c.max_active_paths = 4;
        // SAFETY: `c` and its strings live until the call returns; the
        // library copies them.
        let recognizer = unsafe { (api.recognizer)(&c) };
        if recognizer.is_null() {
            return Err("the library did not load the model".into());
        }
        Ok(Sherpa {
            api,
            recognizer,
            listener: path(dir, LISTENER)?,
        })
    }
}

#[derive(Deserialize)]
struct Heard {
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    timestamps: Vec<f64>,
    #[serde(default)]
    durations: Vec<f64>,
}

/// The words of a result. A token that begins with a space begins a word.
fn words(h: &Heard, samples: usize) -> Vec<Word> {
    let mut words: Vec<Word> = vec![];
    for (i, t) in h.tokens.iter().enumerate() {
        let sample = |s: f64| ((s * RATE as f64) as usize).min(samples);
        let at = h.timestamps.get(i).copied().unwrap_or_default();
        let to = sample(at + h.durations.get(i).copied().unwrap_or(0.08));
        let piece = t.trim_start_matches([' ', '\u{2581}']);
        match words.last_mut() {
            Some(w) if piece.len() == t.len() => {
                w.text.push_str(piece);
                w.to = to;
            }
            _ => words.push(Word {
                text: piece.to_string(),
                from: sample(at),
                to,
            }),
        }
    }
    words.retain(|w| !w.text.is_empty());
    words
}

impl Engine for Sherpa {
    fn listener(&self) -> Result<Box<dyn Listener>, String> {
        // SAFETY: as in `load`.
        let mut c: VadConfig = unsafe { std::mem::zeroed() };
        c.silero = VadModel {
            model: self.listener.as_ptr(),
            threshold: 0.5,
            min_silence: PAUSE as f32 / RATE as f32,
            min_speech: SHORTEST as f32 / RATE as f32,
            window: WINDOW as c_int,
            // The library must not cut: `segment` does.
            max_speech: 100_000.0,
        };
        c.sample_rate = RATE as c_int;
        c.num_threads = 1;
        c.provider = c"cpu".as_ptr();
        // SAFETY: `c` and its strings live until the call returns.
        let vad = unsafe { (self.api.vad)(&c, 30.0) };
        if vad.is_null() {
            return Err("the library did not load the listener".into());
        }
        Ok(Box::new(Ears { api: self.api, vad }))
    }

    fn words(&self, audio: &[i16]) -> Vec<Word> {
        if audio.is_empty() {
            return vec![];
        }
        let samples = floats(audio);
        // SAFETY: the handles are from this library and used by one thread;
        // `samples` lives through the call; the text is freed after the copy.
        let json = unsafe {
            let s = (self.api.stream)(self.recognizer);
            (self.api.stream_audio)(s, RATE as c_int, samples.as_ptr(), samples.len() as c_int);
            (self.api.decode)(self.recognizer, s);
            let j = (self.api.json)(s);
            let text = if j.is_null() {
                String::new()
            } else {
                CStr::from_ptr(j).to_string_lossy().into_owned()
            };
            (self.api.json_free)(j);
            (self.api.stream_free)(s);
            text
        };
        serde_json::from_str::<Heard>(&json)
            .map(|h| words(&h, audio.len()))
            .unwrap_or_default()
    }
}

struct Ears {
    api: Api,
    vad: Handle,
}

impl Listener for Ears {
    fn hears(&mut self, window: &[i16]) -> bool {
        let samples = floats(window);
        // SAFETY: the handle is alive until `drop`; `samples` lives through
        // the call.
        unsafe {
            (self.api.vad_audio)(self.vad, samples.as_ptr(), samples.len() as c_int);
            // The library also keeps the audio of each phrase: not needed.
            (self.api.vad_clear)(self.vad);
            (self.api.vad_speech)(self.vad) != 0
        }
    }

    fn forget(&mut self) {
        // SAFETY: as above.
        unsafe {
            (self.api.vad_flush)(self.vad);
            (self.api.vad_clear)(self.vad);
        }
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        // SAFETY: nobody uses the handle after this.
        unsafe { (self.api.vad_free)(self.vad) }
    }
}

/// The first file that is not in the folder.
pub fn missing(dir: &Path) -> Option<String> {
    libraries(Os::current())
        .iter()
        .chain(MODEL)
        .chain([&LISTENER])
        .find(|f| !dir.join(f).is_file())
        .map(|f| f.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes that a C compiler gives the structs of `c-api.h` 2.0.4 on a
    /// 64-bit computer.
    #[test]
    fn the_structs_have_the_size_of_the_header() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<ModelConfig>(), 520);
        assert_eq!(size_of::<RecognizerConfig>(), 640);
        assert_eq!(size_of::<VadConfig>(), 88);
        assert_eq!(offset_of!(ModelConfig, tokens), 96);
        assert_eq!(offset_of!(ModelConfig, provider), 112);
        assert_eq!(offset_of!(ModelConfig, _f), 504);
        assert_eq!(offset_of!(RecognizerConfig, model), 8);
        assert_eq!(offset_of!(RecognizerConfig, decoding_method), 544);
        assert_eq!(offset_of!(RecognizerConfig, _fst), 624);
        assert_eq!(offset_of!(VadConfig, ten), 56);
    }

    #[test]
    fn tokens_become_words() {
        let h: Heard = serde_json::from_str(
            r#"{"text":" Hello, you","tokens":[" Hel","lo",","," you"],
                "timestamps":[0.0,0.08,0.24,0.40],"durations":[0.08,0.16,0.08,0.16]}"#,
        )
        .unwrap();
        let w = words(&h, 8000);
        assert_eq!(crate::text(&w), "Hello, you");
        assert_eq!((w[0].from, w[0].to), (0, 5120));
        assert_eq!((w[1].from, w[1].to), (6400, 8000));
    }

    #[test]
    fn a_folder_with_no_engine_is_an_error() {
        let dir = std::env::temp_dir().join("ether-no-such-engine");
        assert!(Sherpa::load(&dir, 1).is_err());
        assert!(missing(&dir).is_some());
    }
}
