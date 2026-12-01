"""Verify the real Diffusers FLUX worker on CPU using a tiny RANDOM fixture.

The randomly initialized miniature checkpoint is created in a temporary
directory; no production model weights or meaningful pictures are produced.
Run using the image-specific Python environment.
"""
import argparse
import gc
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace

# Ensure this test can never download model weights.
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TRANSFORMERS_OFFLINE"] = "1"
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from solvera_server.image_worker import FluxPipeline


def make_fixture(destination):
    import torch
    from diffusers import AutoencoderKLFlux2, FlowMatchEulerDiscreteScheduler, Flux2KleinPipeline, Flux2Transformer2DModel
    from tokenizers import Tokenizer, models, pre_tokenizers
    from transformers import PreTrainedTokenizerFast, Qwen3Config, Qwen3ForCausalLM

    torch.manual_seed(7)
    torch.set_num_threads(2)
    vocabulary = {"[PAD]":0, "[UNK]":1, "[BOS]":2, "[EOS]":3, "small":4, "blue":5, "square":6}
    backend = Tokenizer(models.WordLevel(vocabulary, unk_token="[UNK]"))
    backend.pre_tokenizer = pre_tokenizers.Whitespace()
    tokenizer = PreTrainedTokenizerFast(tokenizer_object=backend, pad_token="[PAD]", unk_token="[UNK]",
                                        bos_token="[BOS]", eos_token="[EOS]",
                                        chat_template="{% for message in messages %}{{ message['content'] }}{% endfor %}")
    # 28 tiny language layers supply the pipeline's intermediate hidden states.
    text_encoder = Qwen3ForCausalLM(Qwen3Config(vocab_size=len(vocabulary), hidden_size=16, intermediate_size=32,
        num_hidden_layers=28, num_attention_heads=2, num_key_value_heads=2, head_dim=8,
        max_position_embeddings=1024, pad_token_id=0, bos_token_id=2, eos_token_id=3))
    transformer = Flux2Transformer2DModel(patch_size=1, in_channels=4, num_layers=1, num_single_layers=1,
        attention_head_dim=16, num_attention_heads=2, joint_attention_dim=48, timestep_guidance_channels=32,
        axes_dims_rope=(4,4,4,4), guidance_embeds=False)
    vae = AutoencoderKLFlux2(in_channels=3, out_channels=3, sample_size=256, latent_channels=1,
        down_block_types=("DownEncoderBlock2D",)*4, up_block_types=("UpDecoderBlock2D",)*4,
        block_out_channels=(4,8,8,8), layers_per_block=1, norm_num_groups=1,
        use_quant_conv=False, use_post_quant_conv=False)
    fixture = Flux2KleinPipeline(scheduler=FlowMatchEulerDiscreteScheduler(), vae=vae, text_encoder=text_encoder,
                                 tokenizer=tokenizer, transformer=transformer, is_distilled=True)
    fixture.save_pretrained(destination, safe_serialization=True)


def main():
    from PIL import Image
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dtype", choices=("bf16","fp32"), default="bf16")
    args = parser.parse_args()
    (ROOT / ".tmp").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="flux-cpu-fixture-", dir=ROOT / ".tmp") as directory:
        model = Path(directory) / "model"
        make_fixture(model)
        gc.collect()
        worker = FluxPipeline(SimpleNamespace(device="cpu", cpu_threads=2, dtype=args.dtype, model_path=str(model),
                                             cache_dir=directory, allow_download=False, cpu_offload=False))
        output = Path(directory) / "fixture.png"
        elapsed = worker.generate({"prompt":"small blue square", "width":256, "height":256, "seed":7}, output)
        with Image.open(output) as image:
            assert image.size == (256,256) and image.format == "PNG"
            image.verify()
        print(json.dumps({"cpu_flux_fixture":"passed","device":"cpu","dtype":args.dtype,"dimensions":[256,256],
                          "generation_seconds":round(elapsed,2),"random_untrained_fixture":True}))


if __name__ == "__main__":
    main()
