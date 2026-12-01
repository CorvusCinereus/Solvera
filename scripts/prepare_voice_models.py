"""Extract only the known complete snapshots from the supplied VoiceStudio cache.

No network access and no extraction of blobs, lock files or incomplete snapshots.
Existing complete files are reused; unexpected files are never overwritten.
"""
import argparse
from pathlib import Path
import shutil
import tempfile
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]
SNAPSHOTS = {
    "faster-whisper-large-v3-turbo-ct2": (
        "models--deepdml--faster-whisper-large-v3-turbo-ct2/snapshots/4df90f75321148c3a29a9e2351b7ddf8f5b115a8/",
        ("config.json", "model.bin", "preprocessor_config.json", "README.md", "tokenizer.json", "vocabulary.json"),
    ),
    "OmniVoice": (
        "models--k2-fsa--OmniVoice/snapshots/c5fdb5ccb189668d56333f77ba2629f4cd7535f4/",
        ("config.json", "model.safetensors", "README.md", "tokenizer.json", "tokenizer_config.json", "chat_template.jinja",
         "audio_tokenizer/config.json", "audio_tokenizer/model.safetensors", "audio_tokenizer/preprocessor_config.json",
         "audio_tokenizer/README.md", "audio_tokenizer/LICENSE"),
    ),
}


def prepare(archive, destination):
    destination = destination.resolve()
    with ZipFile(archive) as source:
        jobs = []
        for model, (prefix, files) in SNAPSHOTS.items():
            for name in files:
                entry = source.getinfo(prefix + name)
                target = destination / model / name
                if entry.file_size <= 0 or target.resolve() != target:
                    raise ValueError(f"Invalid file: {name}")
                if target.exists():
                    if not target.is_file() or target.stat().st_size != entry.file_size:
                        raise ValueError(f"Existing file has unexpected size; will not overwrite: {target}")
                    print(f"Reuse: {model}/{name}", flush=True)
                else:
                    jobs.append((entry, target))
        destination.mkdir(parents=True, exist_ok=True)
        required = sum(entry.file_size for entry, _ in jobs)
        if shutil.disk_usage(destination).free < required + 100 * 1024 * 1024:
            raise ValueError("Not enough disk space for selected snapshots")
        for entry, target in jobs:
            target.parent.mkdir(parents=True, exist_ok=True)
            print(f"Extract: {target.relative_to(destination)} ({entry.file_size:,} bytes)", flush=True)
            # ZipFile verifies each entry's CRC when fully read. Keep partial
            # data off the final path until extraction successfully finishes.
            with tempfile.TemporaryDirectory(prefix=".extract-", dir=target.parent) as temp:
                stage = Path(temp) / "payload"
                with source.open(entry) as inp, stage.open("xb") as out:
                    shutil.copyfileobj(inp, out, length=4 * 1024 * 1024)
                if stage.stat().st_size != entry.file_size or target.exists():
                    raise ValueError(f"File changed during extraction: {target}")
                stage.rename(target)
    print(f"Voice snapshots ready: {destination}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, default=Path(r"E:\viocestudio\hf_cache.zip"))
    parser.add_argument("--destination", type=Path, default=ROOT / "data" / ".cache" / "voice-models")
    args = parser.parse_args()
    prepare(args.archive, args.destination)


if __name__ == "__main__":
    main()
