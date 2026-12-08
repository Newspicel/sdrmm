"""Builds the tiny random Cohere Transcribe 2 that crates/dsp checks its speech code against.

Run with transformers and torch installed:
    python scripts/cohere-speech-fixture.py <dir>
    cargo xtask speech-model --from <dir> --out crates/dsp/src/audio/speech/fixtures/cohere-tiny.sdrmmnn
then copy <dir>/expected.json to crates/dsp/src/audio/speech/fixtures/cohere-expected.json.
"""

import json
import sys
from pathlib import Path

import numpy as np
import torch
from transformers import CohereAsrV2Config, CohereAsrV2ForConditionalGeneration
from transformers.models.cohere_asr.feature_extraction_cohere_asr import CohereAsrFeatureExtractor

RATE = 16000
WORD = chr(0x2581)
SPECIAL = ["<unk>", "<|nospeech|>", "<pad>", "<|endoftext|>", "<|startoftranscript|>", "<|pnc|>",
           "<|startofcontext|>", "<|unklang|>", "<|en|>", "<|de|>", "<|verbatim|>", "<|clean|>"]
PIECES = SPECIAL + [WORD, "a", "e", "i", "o", WORD + "d", "er", "s", "t", "n", "<0xC3>", "<0x9F>", ".", ","]
PROMPT = [WORD, "<|startofcontext|>", "<|startoftranscript|>", "<|pnc|>", "<|verbatim|>", "<|unklang|>"]
MAX_LENGTH = 16
SEED = 2


def audio():
    n = np.arange(RATE, dtype=np.float64)
    sweep = 0.3 * np.sin(2 * np.pi * (200 + 150 * n / RATE) * n / RATE)
    tone = 0.1 * np.sin(2 * np.pi * 1234 * n / RATE)
    return (sweep + tone).astype(np.float32)


def config():
    ids = {piece: index for index, piece in enumerate(PIECES)}
    return CohereAsrV2Config(
        encoder_config={
            "hidden_size": 32,
            "num_hidden_layers": 2,
            "num_attention_heads": 2,
            "intermediate_size": 48,
            "subsampling_conv_channels": 8,
            "num_mel_bins": 128,
            "initializer_range": 0.2,
        },
        decoder_config={
            "hidden_size": 32,
            "num_hidden_layers": 2,
            "num_attention_heads": 4,
            "num_key_value_heads": 2,
            "head_dim": 8,
            "intermediate_size": 48,
            "vocab_size": len(PIECES),
            "initializer_range": 0.5,
            "pad_token_id": ids["<pad>"],
            "bos_token_id": ids["<|startoftranscript|>"],
            "eos_token_id": ids["<|endoftext|>"],
        },
        alignment_head_config={"vocab_size": 10, "hidden_size": 8, "word_timestamp_layer": 0, "word_boundary_layer": 1},
        vocab_size=len(PIECES),
        pad_token_id=ids["<pad>"],
        bos_token_id=ids["<|startoftranscript|>"],
        eos_token_id=ids["<|endoftext|>"],
        decoder_start_token_id=ids[WORD],
    )


def randomise(model):
    with torch.no_grad():
        for name, param in model.named_parameters():
            if "norm" in name and name.endswith("weight"):
                param.uniform_(0.5, 1.5)
            elif param.dim() == 1:
                param.normal_(0, 0.1)
        for module in model.modules():
            if isinstance(module, torch.nn.BatchNorm1d):
                module.running_mean.normal_(0, 0.1)
                module.running_var.uniform_(0.5, 1.5)
        for param in model.parameters():
            param.copy_(param.half().float())


def write_side_files(out, extractor):
    ids = {piece: index for index, piece in enumerate(PIECES)}
    added = [{"id": ids[token], "content": token, "special": True} for token in SPECIAL]
    (out / "tokenizer.json").write_text(json.dumps({"model": {"type": "BPE", "vocab": ids}, "added_tokens": added}))
    (out / "processor_config.json").write_text(json.dumps({
        "feature_extractor": extractor.to_dict(),
        "prompt_template": [WORD, "<|startofcontext|>", "<|startoftranscript|>", "<|pnc|>",
                            "<|{transcript_mode}|>", "<|{language}|>"],
        "prompt_slots": {
            "language": {"values": ["de", "en"], "default": None, "auto": "unklang"},
            "transcript_mode": {"values": ["verbatim", "clean"], "default": "verbatim"},
        },
    }))
    (out / "generation_config.json").write_text(json.dumps({"max_length": MAX_LENGTH}))


def main(out):
    out.mkdir(parents=True, exist_ok=True)
    torch.manual_seed(SEED)
    model = CohereAsrV2ForConditionalGeneration(config()).eval()
    randomise(model)
    model.save_pretrained(out)
    extractor = CohereAsrFeatureExtractor(dither=0.0)
    write_side_files(out, extractor)
    inputs = extractor(audio(), sampling_rate=RATE, return_tensors="pt")
    inputs.pop("audio_chunk_index")
    prompt = torch.tensor([[PIECES.index(token) for token in PROMPT]])
    with torch.no_grad():
        encoded = model.model.encoder(inputs.input_features, attention_mask=inputs.attention_mask)
        frames = int(encoded.attention_mask.sum())
        generated = model.generate(**inputs, decoder_input_ids=prompt, max_length=MAX_LENGTH, do_sample=False)
    tokens = [t for t in generated[0].tolist()[len(PROMPT):] if t != PIECES.index("<|endoftext|>")]
    (out / "expected.json").write_text(json.dumps({
        "encoded": encoded.last_hidden_state[0, :frames].flatten().tolist(),
        "frames": frames,
        "tokens": tokens,
    }))
    print("frames", frames, "tokens", tokens)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
