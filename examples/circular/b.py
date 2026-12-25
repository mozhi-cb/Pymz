"""Circular import fixture."""

from . import c


def through_c():
    return c.pong()
