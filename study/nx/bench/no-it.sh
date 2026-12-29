#!/bin/sh
# A Cargo `runner`: starts each test program, but not `it`, when NO_IT is set.
# `it` takes the same time in each setup, so bench.py measures it on its own.
# IT_ONLY=<name> runs only that test of it.
case "$NO_IT:$1" in
  1:*/it-*) [ -n "$IT_ONLY" ] && exec "$@" "$IT_ONLY" ;;
esac
case "$NO_IT:$1" in
  1:*/it-*) case " $* " in *" --list "*) ;; *) echo "SKIPPED it"; exit 0 ;; esac ;;
esac
exec "$@"
