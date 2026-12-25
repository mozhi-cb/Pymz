import pytest

from mzpy.targets import get_target


def test_linux_target() -> None:
    assert get_target("linux-aarch64").triple == "aarch64-linux-gnu"


def test_android_target() -> None:
    assert get_target("android-arm64").triple == "aarch64-linux-android"


def test_unknown_target_fails() -> None:
    with pytest.raises(ValueError):
        get_target("windows-x64")
