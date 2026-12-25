"""Supported target descriptors."""

from __future__ import annotations

import os
import platform
from dataclasses import dataclass


@dataclass(frozen=True)
class Target:
    name: str
    system: str
    machine: str
    triple: str
    shared_suffix: str = ".so"


TARGETS = {
    "linux-aarch64": Target("linux-aarch64", "Linux", "aarch64", "aarch64-linux-gnu"),
    "android-arm64": Target("android-arm64", "Android", "aarch64", "aarch64-linux-android"),
}


def get_target(name: str) -> Target:
    try:
        return TARGETS[name]
    except KeyError as exc:
        raise ValueError(f"Unsupported target: {name}") from exc


def host_matches(target: Target) -> bool:
    machine = platform.machine().lower()
    machine = {"arm64": "aarch64"}.get(machine, machine)
    if target.name == "android-arm64":
        return platform.system() == "Linux" and "ANDROID_ROOT" in os.environ
    return platform.system() == target.system and machine == target.machine
