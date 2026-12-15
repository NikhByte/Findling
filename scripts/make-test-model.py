#!/usr/bin/env python3
"""Builds the tiny stand-in meaning model used by the tests.

It has the same inputs and outputs as a real sentence model, but only knows a few words,
placed so that words of one topic are close together. Needs: pip install onnx tokenizers numpy
"""
import sys, os
import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper
from tokenizers import Tokenizer, models, normalizers, pre_tokenizers, processors

TOPICS = {
    "kitchen": ["kettle", "teapot", "mug", "saucepan"],
    "money": ["invoice", "receipt", "bill", "payment"],
    "travel": ["ticket", "flight", "boarding", "passport"],
    "fruit": ["banana"],
}
out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
    os.path.dirname(__file__), "..", "crates", "core", "tests", "fixtures", "meaning")
os.makedirs(out, exist_ok=True)

specials = ["[PAD]", "[UNK]", "[CLS]", "[SEP]"]
words = [w for ws in TOPICS.values() for w in ws]
vocab = {t: i for i, t in enumerate(specials + words)}
dim = len(TOPICS) + 4
rng = np.random.default_rng(7)
table = np.zeros((len(vocab), dim), dtype=np.float32)
for t, (topic, ws) in enumerate(TOPICS.items()):
    for w in ws:
        v = np.zeros(dim, dtype=np.float32)
        v[t] = 1.0
        v[len(TOPICS):] = rng.normal(0, 0.18, 4)
        table[vocab[w]] = v / np.linalg.norm(v)

ids = helper.make_tensor_value_info("input_ids", TensorProto.INT64, ["b", "s"])
mask = helper.make_tensor_value_info("attention_mask", TensorProto.INT64, ["b", "s"])
kinds = helper.make_tensor_value_info("token_type_ids", TensorProto.INT64, ["b", "s"])
hidden = helper.make_tensor_value_info("last_hidden_state", TensorProto.FLOAT, ["b", "s", dim])
nodes = [
    helper.make_node("Gather", ["table", "input_ids"], ["h"]),
    helper.make_node("Cast", ["attention_mask"], ["m"], to=TensorProto.FLOAT),
    helper.make_node("Unsqueeze", ["m", "two"], ["m3"]),
    helper.make_node("Mul", ["h", "m3"], ["masked"]),
    helper.make_node("ReduceSum", ["masked", "one"], ["sum"], keepdims=1),
    helper.make_node("Mul", ["h", "zero"], ["zeros"]),
    helper.make_node("Add", ["zeros", "sum"], ["last_hidden_state"]),
]
inits = [
    numpy_helper.from_array(table, "table"),
    numpy_helper.from_array(np.array([2], dtype=np.int64), "two"),
    numpy_helper.from_array(np.array([1], dtype=np.int64), "one"),
    numpy_helper.from_array(np.array(0.0, dtype=np.float32), "zero"),
]
graph = helper.make_graph(nodes, "stand_in", [ids, mask, kinds], [hidden], inits)
model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)])
model.ir_version = 8
onnx.checker.check_model(model)
onnx.save(model, os.path.join(out, "model.onnx"))

tok = Tokenizer(models.WordLevel(vocab, unk_token="[UNK]"))
tok.normalizer = normalizers.Lowercase()
tok.pre_tokenizer = pre_tokenizers.Whitespace()
tok.post_processor = processors.TemplateProcessing(
    single="[CLS] $A [SEP]", pair="[CLS] $A [SEP] $B:1 [SEP]:1",
    special_tokens=[("[CLS]", 2), ("[SEP]", 3)])
tok.save(os.path.join(out, "tokenizer.json"))
print("wrote", out)
