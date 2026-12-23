@echo off
setlocal
cd /d "%~dp0"
python Build\offline.py || exit /b 1
set "CARGO_TARGET_DIR="
set "CARGO_HOME=%CD%\target\cargo-home"
set "SDL_DIR=%CD%\target\SDL2-2.32.10\x86_64-w64-mingw32"
set "TARGET=x86_64-pc-windows-gnu"
cargo build --frozen --release --target %TARGET% || exit /b 1
copy /Y "target\%TARGET%\release\wannedview.exe" "bundle\WannedView7.exe" || exit /b 1
cargo build --manifest-path player\Cargo.toml --lib --frozen --release --target %TARGET% || exit /b 1
rustc player\launcher.rs --edition 2021 --target %TARGET% -O -C strip=symbols -C panic=abort -o player\target\%TARGET%\release\wannedmedia.exe || exit /b 1
rustc --edition 2021 Build\package.rs -o target\package.exe || exit /b 1
target\package.exe --media || exit /b 1
makensis WannedView.nsi || exit /b 1
