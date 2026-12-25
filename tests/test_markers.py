"""Marker, requirement, and wheel-tag semantics (offline regression tests).

Covers the two defects found by the live manim release test:
  1. ``parse_requirement`` capturing the marker with its leading ``;``,
     defeating marker parsing and (fail-open) activating every
     extras-gated dependency as a hard requirement.
  2. ``wheel_platform_supported`` rejecting valid PEP 600 tags
     (``manylinux_2_27_aarch64``) and multi-glibc-version tags.
"""

from __future__ import annotations

from mzpy.markers import evaluate_marker, parse_marker, target_environment
from mzpy.resolver import Requirement, _active, parse_requirement
from mzpy.wheels import WheelTags, wheel_platform_supported


def env() -> dict[str, str]:
    environment = target_environment(
        {
            "python_version": "3.11",
            "python_full_version": "3.11.2",
            "sys_platform": "linux",
            "os_name": "posix",
            "platform_machine": "aarch64",
            "implementation_name": "cpython",
        },
        "linux-aarch64",
    )
    # ``_active`` injects extra=""; direct evaluation needs it too.
    environment["extra"] = ""
    return environment


# ------------------------------------------------------------- requirements


def test_requirement_marker_has_no_semicolon() -> None:
    req = parse_requirement('pandas>=2.3; extra == "default"')
    assert req.parsed_ok
    assert req.marker == 'extra == "default"'


def test_requirement_without_marker() -> None:
    req = parse_requirement("six>=1.9")
    assert req.parsed_ok
    assert req.marker is None


def test_requirement_extras_and_specifiers() -> None:
    req = parse_requirement('manimpango<1.0.0,>=0.7.0; python_version >= "3.11"')
    assert req.canonical == "manimpango"
    assert req.specifiers == "<1.0.0,>=0.7.0"
    assert req.marker == 'python_version >= "3.11"'


def test_extras_gated_requirements_are_inactive() -> None:
    environment = env()
    for raw in (
        'pandas>=2.3; extra == "default"',
        'dearpygui>=1.0.0; extra == "gui"',
        'audioop-lts>=0.2.1; python_full_version >= "3.13"',
        'tzdata; sys_platform == "win32"',
    ):
        req = parse_requirement(raw)
        assert req.parsed_ok, raw
        assert not _active(req, environment, ()), raw


def test_marker_gated_requirements_for_target() -> None:
    environment = env()
    for raw in (
        "six>=1.9",
        'numpy>=2.0.2; python_version < "3.14"',
        'srt>=3.0.0; os_name == "posix"',
    ):
        req = parse_requirement(raw)
        assert _active(req, environment, ()), raw


# ----------------------------------------------------------------- markers


def test_marker_flat_and_or() -> None:
    environment = env()
    assert evaluate_marker('python_version >= "3.6" and sys_platform == "linux"', environment)
    assert evaluate_marker('sys_platform == "windows" or python_version >= "3"', environment)
    assert not evaluate_marker(
        'sys_platform == "windows" and python_version >= "3"', environment
    )


def test_marker_and_binds_tighter_than_or() -> None:
    environment = env()
    assert evaluate_marker(
        'os_name == "windows" or os_name == "posix" and python_version >= "3"', environment
    )
    assert not evaluate_marker(
        'os_name == "windows" or os_name == "nt" and python_version >= "3"', environment
    )


def test_marker_parenthesized_groups() -> None:
    environment = env()
    # psutil's real-world form: group first.
    assert not evaluate_marker(
        '(os_name == "nt" and implementation_name != "pypy") and extra == "dev"',
        environment,
    )
    # Group after a keyword (splitting must not eat the "(").
    assert not evaluate_marker(
        'extra == "dev" and (os_name == "nt" or sys_platform == "win32")',
        environment,
    )
    assert evaluate_marker(
        'python_version >= "3" and (os_name == "posix" or sys_platform == "win32")',
        environment,
    )
    # Nested groups.
    assert not evaluate_marker(
        '((os_name == "nt" or sys_platform == "win32") and extra == "dev")',
        environment,
    )


def test_marker_membership() -> None:
    environment = env()
    # Variable-first membership (the supported form).
    assert evaluate_marker('sys_platform in "linux win32"', environment)
    assert evaluate_marker('sys_platform not in "win32 darwin"', environment)
    assert not evaluate_marker('sys_platform in "win32 darwin"', environment)


def test_marker_unparseable_fail_open() -> None:
    environment = env()
    for text in ("(a", "garbage", "x =="):
        assert parse_marker(text) is None
        # Conservative: keep the requirement, never guess an exclusion.
        assert evaluate_marker(text, environment)


# ------------------------------------------------------------- wheel tags


def tags(platform: str, python: str = "cp311", abi: str = "cp311") -> WheelTags:
    return WheelTags(
        python_tags=tuple(python.split(".")),
        abi_tags=tuple(abi.split(".")),
        platform_tags=tuple(platform.split(".")),
    )


def test_platform_tags_pep600() -> None:
    for platform in (
        "manylinux_2_27_aarch64",
        "manylinux_2_17_aarch64",
        "manylinux_2_17_2_28_aarch64",
        "manylinux2014_aarch64",
        "musllinux_1_2_aarch64",
        "linux_aarch64",
        "aarch64",
    ):
        assert wheel_platform_supported(tags(platform), "linux-aarch64"), platform


def test_platform_tags_reject_other_architectures() -> None:
    for platform in (
        "manylinux_2_27_x86_64",
        "manylinux2014_x86_64",
        "win_amd64",
        "macosx_11_0_arm64",
    ):
        assert not wheel_platform_supported(tags(platform), "linux-aarch64"), platform


def test_platform_tags_any() -> None:
    assert wheel_platform_supported(tags("any"), "linux-aarch64")


def test_platform_tags_android_explicit_only() -> None:
    assert wheel_platform_supported(tags("android_24_aarch64"), "android-arm64")
    assert not wheel_platform_supported(tags("manylinux_2_27_aarch64"), "android-arm64")


def test_requirement_dataclass_fields() -> None:
    requirement = Requirement(
        raw="six>=1.9",
        name="six",
        canonical="six",
        specifiers=">=1.9",
    )
    assert requirement.parsed_ok
    assert requirement.marker is None
