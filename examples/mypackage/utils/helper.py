"""Utilities subpackage (namespace style, no __init__.py)."""


def label(value: float) -> str:
    if value < 0:
        return "negative"
    if value == 0:
        return "zero"
    return "positive"
