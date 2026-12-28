use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use sherpa_onnx::{
    GenerationConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
    OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig, OfflineTtsSupertonicModelConfig,
};

pub const MIC_RATE: u32 = 16000;

fn threads() -> i32 {
    std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 6)) as i32
}

pub struct Ears(OfflineRecognizer);

impl Ears {
    pub fn load(dir: &Path) -> Result<Self> {
        let file = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.transducer = OfflineTransducerModelConfig {
            encoder: file("encoder.int8.onnx"),
            decoder: file("decoder.int8.onnx"),
            joiner: file("joiner.int8.onnx"),
        };
        config.model_config.tokens = file("tokens.txt");
        config.model_config.model_type = Some("nemo_transducer".into());
        config.model_config.num_threads = threads();
        OfflineRecognizer::create(&config)
            .map(Ears)
            .context("could not load the speech recognition model")
    }

    pub fn transcribe(&self, samples: &[f32]) -> String {
        let stream = self.0.create_stream();
        stream.accept_waveform(MIC_RATE as i32, samples);
        self.0.decode(&stream);
        stream
            .get_result()
            .map(|r| r.text.trim().to_string())
            .unwrap_or_default()
    }
}

pub struct Mouth(OfflineTts);

impl Mouth {
    pub fn load(dir: &Path) -> Result<Self> {
        let file = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
        let config = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                supertonic: OfflineTtsSupertonicModelConfig {
                    duration_predictor: file("duration_predictor.int8.onnx"),
                    text_encoder: file("text_encoder.int8.onnx"),
                    vector_estimator: file("vector_estimator.int8.onnx"),
                    vocoder: file("vocoder.int8.onnx"),
                    tts_json: file("tts.json"),
                    unicode_indexer: file("unicode_indexer.bin"),
                    voice_style: file("voice.bin"),
                },
                num_threads: threads(),
                ..Default::default()
            },
            ..Default::default()
        };
        OfflineTts::create(&config)
            .map(Mouth)
            .context("could not load the voice model")
    }

    pub fn rate(&self) -> u32 {
        self.0.sample_rate() as u32
    }

    pub fn voices(&self) -> i32 {
        self.0.num_speakers()
    }

    pub fn say(&self, text: &str, lang: &str, voice: i32, speed: f32) -> Option<Vec<f32>> {
        let config = GenerationConfig {
            sid: voice,
            speed,
            num_steps: 5,
            extra: Some(HashMap::from([("lang".to_string(), lang.into())])),
            ..Default::default()
        };
        self.0
            .generate_with_config(
                &text.replace('\0', ""),
                &config,
                None::<fn(&[f32], f32) -> bool>,
            )
            .map(|a| a.samples().to_vec())
    }
}
