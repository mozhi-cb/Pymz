"""Example multi-module package used by tests and CI.

Demonstrates nested packages, relative and absolute imports, package
data files, and an external (standard library) dependency.
"""

__version__ = "1.0.0"

from .math.fast import fast_add, fast_mul
