#!/usr/bin/env python3
"""Rebuild CHK's Core ML packages from the pinned, unchanged ONNX weights.

Conversion environment (Python 3.13, macOS arm64):
    pip install coremltools==9.0 onnx==1.23.2 onnx2torch==1.5.15 \
        torch==2.15.0 torchvision==0.29.2 numpy==2.5.5
    python moderation/convert-coreml.py

The conversion tools are development dependencies, never shipped with the app.
Before replacing bundled models, compare the output scores and the existing
threshold decisions with the original ONNX models using ONNX Runtime or Tract.
Also measure cold loading and warm prediction on a supported Apple device.
Conversion checks do not establish the classifier's accuracy on harmful content.
"""

import argparse
import hashlib
from pathlib import Path

import coremltools as ct
import numpy as np
import onnx
from onnx2torch import convert
import torch


class CoreMLConversion:
    @staticmethod
    def fixed_shapes(model, shape):
        """Specialize only shape expressions for the supported batch-one input.

        onnx2torch does not implement Reshape.allowzero=1. These particular
        shape expressions contain no zero, so both reshape meanings coincide.
        Refuse to change them if a future model introduces a literal zero or a
        shape calculation that this small evaluator cannot resolve.
        """
        values = {
            value.name: onnx.numpy_helper.to_array(value)
            for value in model.graph.initializer
        }
        for node in model.graph.node:
            attributes = {
                attribute.name: onnx.helper.get_attribute_value(attribute)
                for attribute in node.attribute
            }
            if node.op_type == "Shape" and node.input[0] == "image":
                values[node.output[0]] = np.asarray(shape, dtype=np.int64)[
                    attributes.get("start", 0):attributes.get("end", len(shape))
                ]
            elif node.op_type == "Concat" and all(value in values for value in node.input):
                values[node.output[0]] = np.concatenate(
                    [values[value] for value in node.input], axis=attributes["axis"]
                )
            elif node.op_type == "Reshape" and attributes.get("allowzero") == 1:
                target = values[node.input[1]]
                if not np.all(target != 0):
                    raise ValueError("Cannot change literal-zero reshape semantics")
                name = node.name + "_fixed_shape"
                model.graph.initializer.append(onnx.numpy_helper.from_array(target, name))
                node.input[1] = name
                for attribute in node.attribute:
                    if attribute.name == "allowzero":
                        attribute.i = 0
        return model

    @staticmethod
    def build(directory, destination, name):
        gore = name == "gore"
        filename = "gore.onnx" if gore else "model.onnx"
        expected = (
            "8c28c49d9075f3ad15ebdc2961f02d5b3f99be944815b848b49c9f0e6f3fb689"
            if gore else
            "0dca163d933af88e03fa0f9d233655857e9cc9f38bfd2bc28ba57c486d70feaf"
        )
        source_file = directory / filename
        if hashlib.sha256(source_file.read_bytes()).hexdigest() != expected:
            raise ValueError(f"Unexpected source weights: {source_file}")
        shape = (1, 3, 224, 224) if gore else (1, 224, 224, 3)
        source = onnx.load(source_file)
        if gore:
            # ONNX's own adapter converts opset-18 reduction axes inputs into
            # the equivalent opset-17 attributes understood by onnx2torch.
            source = onnx.version_converter.convert_version(source, 17)
            source = CoreMLConversion.fixed_shapes(source, shape)
        module = convert(source).eval()
        torch.manual_seed(0)
        example = torch.rand(shape) * (255.0 if gore else 1.0)
        with torch.no_grad():
            traced = torch.jit.trace(module, example)
        model = ct.convert(
            traced,
            source="pytorch",
            convert_to="mlprogram",
            minimum_deployment_target=ct.target.iOS15,
            inputs=[ct.TensorType(name="image", shape=shape, dtype=np.float32)],
            outputs=[ct.TensorType(name="scores", dtype=np.float32)],
            compute_precision=ct.precision.FLOAT32,
            skip_model_load=True,
        )
        model.short_description = "On-device " + ("gore" if gore else "sexual-imagery") + " classifier"
        model.author = "Owen Elliott / SwiftFormer" if gore else "GantMan / Fyko"
        model.license = "MIT; SwiftFormer Apache-2.0" if gore else "MIT"
        model.input_description["image"] = (
            "RGB float32 NCHW [1,3,224,224], values 0..255; normalization is included"
            if gore else
            "RGB float32 NHWC [1,224,224,3], values 0..1"
        )
        model.output_description["scores"] = (
            "[NSFL (gore), NSFW, SFW] probabilities"
            if gore else
            "[drawing, hentai, neutral, pornography, sexually suggestive] probabilities"
        )
        model.user_defined_metadata["chk.source.sha256"] = expected
        model.user_defined_metadata["chk.precision"] = "float32"
        model.user_defined_metadata["chk.source.file"] = filename
        destination.mkdir(parents=True, exist_ok=True)
        output = destination / f"{name}.mlpackage"
        model.save(output)
        print(f"Saved {output}", flush=True)

    @staticmethod
    def main():
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--output", type=Path, default=Path(__file__).resolve().parent)
        parser.add_argument("--model", choices=["sexual", "gore", "all"], default="all")
        arguments = parser.parse_args()
        directory = Path(__file__).resolve().parent
        names = ["sexual", "gore"] if arguments.model == "all" else [arguments.model]
        for name in names:
            CoreMLConversion.build(directory, arguments.output, name)


if __name__ == "__main__":
    CoreMLConversion.main()
