# Keep absolute build paths out of the Rust and native objects
export RUSTFLAGS="--remap-path-prefix=$PWD=."
export CFLAGS="-ffile-prefix-map=$PWD=."
export CXXFLAGS="$CFLAGS"
export AR="$PWD/packaging/ordered-ar.py"
