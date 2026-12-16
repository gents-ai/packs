#!/bin/sh
set -eu
: "${FLASKR_DEFRA_LIBRARY:?Set the absolute path to the staged library}"
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
rev=2c1b30d0503cfb064f1cb252e6614a06915a362a
git -C "$1" archive -o "$scratch/source.tar" "$rev" examples/tutorial
cd "$scratch"
tar xf source.tar
cd examples/tutorial
python -B "$here/../../scripts/migrate.py" plan . --out "$scratch/plan.json"
python -B -m pytest -q
cd ../..
git apply --unidiff-zero "$here/rewrite.patch"
cd examples/tutorial
cp "$here/store.py" flaskr/
python -B -m pytest -q
/usr/bin/time -l python -B "$here/rehearse.py"
