#!/bin/sh
# Fails unless the Linux executable given is statically linked, then shows its version.
set -eu
bin=$1
file "$bin"
if ldd "$bin" 2>&1 | grep -Eq 'not a dynamic executable|statically linked'; then
  "$bin" --version
else
  echo "::error::$bin is dynamically linked:"
  ldd "$bin"
  exit 1
fi
