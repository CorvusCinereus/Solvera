"""Local speech inference worker; JSON lines over private stdin/stdout only."""
import argparse
from contextlib import redirect_stdout
import json
import math
from pathlib import Path
import struct
import sys
import wave


ASR_MODEL = "deepdml/faster-whisper-large-v3-turbo-ct2"
TTS_MODEL = "k2-fsa/OmniVoice"
PRESETS = {
    "female": "female", "male": "male",
    "female_low": "female, low pitch", "male_low": "male, low pitch",
    "female_high": "female, high pitch", "male_high": "male, high pitch",
}
MAX_SPEECH_CHARS = 1000
MAX_INPUT_SECONDS = 60
MAX_OUTPUT_SECONDS = 180
MAX_AUDIO_BYTES = 12 * 1024 * 1024
MIN_REFERENCE_SECONDS = 2
MAX_REFERENCE_SECONDS = 15
MAX_REFERENCE_BYTES = 3 * 1024 * 1024
MAX_REFERENCE_B64 = 4 * ((MAX_REFERENCE_BYTES + 2) // 3)
MAX_REFERENCE_JSON = MAX_REFERENCE_B64 + 65536
ASR_FILES = ("config.json", "model.bin", "tokenizer.json", "vocabulary.json", "preprocessor_config.json")
TTS_FILES = ("config.json", "model.safetensors", "tokenizer.json", "tokenizer_config.json",
             "audio_tokenizer/config.json", "audio_tokenizer/model.safetensors", "audio_tokenizer/preprocessor_config.json")


class VoiceWorkerError(Exception):
    pass


def has_weights(path, files):
    return path.is_dir() and all((path / file).is_file() and (path / file).stat().st_size > 0 for file in files)


def read_pcm(path, target_rate=16000):
    """Decode only the validated PCM WAV format, then resample locally.

    Passing an ndarray also avoids the PyAV/FFmpeg decoder dependency for
    the supported input format and its version-dependent av.open arguments.
    """
    import numpy as np
    with wave.open(str(path), "rb") as reader:
        channels, width, rate, frames, compression, _ = reader.getparams()
        if (channels not in (1, 2) or width != 2 or compression != "NONE" or
                not 8000 <= rate <= 48000 or not 0 < frames <= rate * MAX_INPUT_SECONDS):
            raise VoiceWorkerError("voice_transcription_failed")
        pcm = np.frombuffer(reader.readframes(frames), dtype="<i2").astype(np.float32)
    if pcm.size != frames * channels:
        raise VoiceWorkerError("voice_transcription_failed")
    pcm = pcm.reshape(-1, channels).mean(axis=1) / np.float32(32768.0)
    if rate != target_rate:
        from scipy.signal import resample_poly
        factor = math.gcd(rate, target_rate)
        pcm = resample_poly(pcm, target_rate // factor, rate // factor)
    return np.ascontiguousarray(pcm, dtype=np.float32)


def pcm_for_whisper(path):
    return read_pcm(path, 16000)


class LocalVoice:
    def __init__(self, args):
        self.args = args
        self.asr = self.tts = self.torch = None

    def load_asr(self):
        if self.asr is not None:
            return
        if not has_weights(Path(self.args.asr_path), ASR_FILES):
            raise VoiceWorkerError("voice_asr_weights_missing")
        try:
            from faster_whisper import WhisperModel
        except (ImportError, OSError):
            raise VoiceWorkerError("voice_asr_dependencies_missing") from None
        try:
            self.asr = WhisperModel(self.args.asr_path, device=self.args.asr_device,
                                    compute_type="int8" if self.args.asr_device == "cpu" else "float16",
                                    local_files_only=True)
        except Exception:
            raise VoiceWorkerError("voice_asr_load_failed") from None

    def load_tts(self):
        if self.tts is not None:
            return
        if not has_weights(Path(self.args.tts_path), TTS_FILES):
            raise VoiceWorkerError("voice_tts_weights_missing")
        try:
            import torch
            from omnivoice import OmniVoice
        except (ImportError, OSError):
            raise VoiceWorkerError("voice_tts_dependencies_missing") from None
        if self.args.tts_device == "cuda" and not torch.cuda.is_available():
            raise VoiceWorkerError("voice_cuda_unavailable")
        try:
            self.tts = OmniVoice.from_pretrained(
                self.args.tts_path, device_map="cuda:0" if self.args.tts_device == "cuda" else "cpu",
                dtype=torch.float16 if self.args.tts_device == "cuda" else torch.float32,
                local_files_only=True)
            self.torch = torch
        except Exception:
            raise VoiceWorkerError("voice_tts_load_failed") from None

    def transcribe(self, path, language):
        self.load_asr()
        try:
            segments, info = self.asr.transcribe(pcm_for_whisper(path), language=None if language == "auto" else language,
                                                 beam_size=5, vad_filter=True)
            text = "".join(segment.text for segment in segments).strip()
            return {"text": text, "language": info.language}
        except Exception:
            raise VoiceWorkerError("voice_transcription_failed") from None

    def synthesize(self, text, voice, speed, path, reference_input=None, reference_text=None):
        self.load_tts()
        try:
            import numpy as np
            import soundfile as sf
            rate = int(self.tts.sampling_rate)
            with self.torch.inference_mode():
                if reference_input:
                    if not reference_text:
                        raise VoiceWorkerError("voice_reference_text_required")
                    ref = self.torch.from_numpy(read_pcm(reference_input, rate))
                    audio = self.tts.generate(text=text, ref_audio=(ref, rate), ref_text=reference_text,
                                              speed=speed, num_step=16)
                else:
                    audio = self.tts.generate(text=text, instruct=PRESETS[voice], speed=speed, num_step=16)
            samples = np.asarray(audio[0], dtype=np.float32).reshape(-1)
            if not 8000 <= rate <= 48000 or not 0 < len(samples) <= rate * MAX_OUTPUT_SECONDS or not np.isfinite(samples).all():
                raise VoiceWorkerError("voice_output_invalid")
            sf.write(path, np.clip(samples, -1, 1), rate, format="WAV", subtype="PCM_16")
        except VoiceWorkerError:
            raise
        except self.torch.cuda.OutOfMemoryError:
            raise VoiceWorkerError("voice_cuda_out_of_memory") from None
        except Exception:
            raise VoiceWorkerError("voice_synthesis_failed") from None


def mock_speech(path):
    """A short tone for transport tests, not model-generated speech."""
    with wave.open(path, "wb") as out:
        out.setparams((1, 2, 24000, 0, "NONE", "not compressed"))
        out.writeframes(b"".join(struct.pack("<h", int(1000 * math.sin(i * 0.1))) for i in range(6000)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider", required=True, choices=("local", "mock"))
    parser.add_argument("--asr-path", required=True)
    parser.add_argument("--tts-path", required=True)
    parser.add_argument("--asr-device", choices=("cpu", "cuda"), required=True)
    parser.add_argument("--tts-device", choices=("cpu", "cuda"), required=True)
    args = parser.parse_args()
    voice = LocalVoice(args) if args.provider == "local" else None
    protocol = sys.stdout
    for line in sys.stdin:
        try:
            request = json.loads(line)
            result = {"ok": True}
            with redirect_stdout(sys.stderr):
                op = request["op"]
                if op == "warm_asr":
                    if voice:
                        voice.load_asr()
                elif op == "warm_tts":
                    if voice:
                        voice.load_tts()
                elif op == "transcribe":
                    result.update(voice.transcribe(request["input"], request["language"]) if voice else
                                  {"text": "这是一段模拟语音测试。", "language": "zh"})
                elif op == "synthesize":
                    if voice:
                        voice.synthesize(request["text"], request["voice"], request["speed"], request["output"],
                                         request.get("reference_input"), request.get("reference_text"))
                    else:
                        mock_speech(request["output"])
                else:
                    raise VoiceWorkerError("voice_worker_protocol_error")
        except VoiceWorkerError as exc:
            result = {"ok": False, "error": str(exc)}
        except Exception:
            result = {"ok": False, "error": "voice_worker_internal_error"}
        print(json.dumps(result, ensure_ascii=False, separators=(",", ":")), file=protocol, flush=True)


if __name__ == "__main__":
    main()
