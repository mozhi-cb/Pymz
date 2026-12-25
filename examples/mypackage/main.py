"""Entry helpers: absolute imports inside the package."""

import mypackage.math.fast as fast
import mypackage.utils.helper as helper
import math as _math

from .math import fast as fast_rel


def hypotenuse(a: float, b: float) -> float:
    return _math.sqrt(fast.fast_add(a * a, b * b))


def describe(value: float) -> str:
    return helper.label(value)
