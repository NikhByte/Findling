#!/usr/bin/env python3
"""Builds the tiny stand-in picture model used by the tests.

The vision side turns a picture into its average colour; the text side knows the words red,
green and blue. Same inputs and outputs shape as a real CLIP pair. Needs: pip install onnx tokenizers numpy
"""
import sys, os
import numpy as np
from onnx import TensorProto, helper, numpy_helper, save
from tokenizers import Tokenizer, models, pre_tokenizers

out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
    os.path.dirname(__file__), "..", "crates", "core", "tests", "fixtures", "pictures")
os.makedirs(out, exist_ok=True)

vocab = {"[PAD]": 0, "[UNK]": 1, "red": 2, "green": 3, "blue": 4}
table = np.array([[0, 0, 0], [0, 0, 0], [1, -1, -1], [-1, 1, -1], [-1, -1, 1]], dtype=np.float32)

tok = Tokenizer(models.WordLevel(vocab, unk_token="[UNK]"))
tok.pre_tokenizer = pre_tokenizers.Whitespace()
tok.save(os.path.join(out, "tokenizer.json"))

# vision: [1,3,224,224] -> mean over height and width -> [1,3]
pixels = helper.make_tensor_value_info("pixel_values", TensorProto.FLOAT, [1, 3, 224, 224])
embeds = helper.make_tensor_value_info("image_embeds", TensorProto.FLOAT, [1, 3])
axes = numpy_helper.from_array(np.array([2, 3], dtype=np.int64), "axes")
vision = helper.make_graph([helper.make_node("ReduceMean", ["pixel_values", "axes"], ["image_embeds"], keepdims=0)],
                           "vision", [pixels], [embeds], [axes])
save(helper.make_model(vision, opset_imports=[helper.make_opsetid("", 18)], ir_version=9), os.path.join(out, "vision.onnx"))

# text: ids -> table rows -> mean over tokens -> [1,3]
ids = helper.make_tensor_value_info("input_ids", TensorProto.INT64, ["b", "s"])
mask = helper.make_tensor_value_info("attention_mask", TensorProto.INT64, ["b", "s"])
text_out = helper.make_tensor_value_info("text_embeds", TensorProto.FLOAT, [1, 3])
t_axes = numpy_helper.from_array(np.array([1], dtype=np.int64), "t_axes")
nodes = [
    helper.make_node("Gather", ["table", "input_ids"], ["rows"], axis=0),
    helper.make_node("ReduceMean", ["rows", "t_axes"], ["text_embeds"], keepdims=0),
]
text = helper.make_graph(nodes, "text", [ids, mask], [text_out], [numpy_helper.from_array(table, "table"), t_axes])
save(helper.make_model(text, opset_imports=[helper.make_opsetid("", 18)], ir_version=9), os.path.join(out, "text.onnx"))
