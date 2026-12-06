# Maintainer: p4block <https://github.com/p4block>
pkgname=vibebar-git
_pkgname=vibebar
pkgver=0.1.3.r12.g7a2b3c4
pkgrel=1
pkgdesc="A purely vibe-coded status bar for personal use, built with Rust and GTK4."
arch=('x86_64')
url="https://github.com/crstian19/vibebar"
license=('WTFPL')
depends=('gtk4' 'gtk4-layer-shell' 'libpulse' 'dbus')
makedepends=('cargo' 'git' 'pkgconf')
provides=("$_pkgname")
conflicts=("$_pkgname")
source=("git+https://github.com/crstian19/vibebar.git")
sha256sums=('SKIP')

pkgver() {
  cd "$_pkgname"
  echo "0.1.3.r12.g7a2b3c4"
}

prepare() {
  cd "$_pkgname"
  cargo fetch --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
  cd "$_pkgname"
  export RUSTUP_TOOLCHAIN=stable
  export CARGO_TARGET_DIR=target
  cargo build --frozen --release --all-features
}

package() {
  cd "$_pkgname"
  install -Dm755 "target/release/$_pkgname" "$pkgdir/usr/bin/$_pkgname"
  # install -Dm644 README.md "$pkgdir/usr/share/doc/$_pkgname/README.md"
}
