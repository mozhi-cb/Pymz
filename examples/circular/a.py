"""Circular import fixture: a -> b -> c -> a."""


def start():
    from . import b

    return b.through_c()
