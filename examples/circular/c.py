"""Circular import fixture."""

from . import a


def ping():
    return "pong"


def pong():
    return a.start()
