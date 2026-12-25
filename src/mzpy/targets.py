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
    label: str = ""  # human-readable, e.g. "Linux ARM64"

    def __post_init__(self) -> None:
        if not self.label:
            object.__setattr__(self, "label", f"{self.system} {self.machine}")


TARGETS = {
    "linux-aarch64": Target(
        "linux-aarch64", "Linux", "aarch64", "aarch64-linux-gnu",
        label="Linux ARM64",
    ),
    "android-arm64": Target(
        "android-arm64", "Android", "aarch64", "aarch64-linux-android",
        label="Android ARM64",
    ),
}

#: CLI aliases accepted in addition to the canonical names.
TARGET_ALIASES = {
    "linux-arm64": "linux-aarch64",
    "aarch64-linux": "linux-aarch64",
    "android-aarch64": "android-arm64",
}


def get_target(name: str) -> Target:
    """Look up a target by canonical name or alias."""
    canonical = TARGET_ALIASES.get(name, name)
    try:
        return TARGETS[canonical]
    except KeyError as exc:
        supported = ", ".join(sorted(TARGETS))
        raise ValueError(
            f"Unsupported target: {name} (supported: {supported})"
        ) from exc


def host_matches(target: Target) -> bool:
    machine = platform.machine().lower()
    machine = {"arm64": "aarch64"}.get(machine, machine)
    if target.name == "android-arm64":
        return platform.system() == "Linux" and "ANDROID_ROOT" in os.environ
    return platform.system() == target.system and machine == target.machine


def default_host_target() -> Target | None:
    """The supported target matching the build host, if any."""
    for target in (TARGETS["linux-aarch64"], TARGETS["android-arm64"]):
        if host_matches(target):
            return target
    return None
