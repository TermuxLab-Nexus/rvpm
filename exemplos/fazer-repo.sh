#!/bin/sh
# Compila os exemplos para RISC-V, empacota com o rvpm e gera o repositório em exemplos/repo/
set -e
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
T=riscv64gc-unknown-linux-musl
RVPM="cargo run -q --release --manifest-path ../Cargo.toml --"
RF="-C linker=rust-lld -C target-feature=+crt-static"
rm -rf repo stage && mkdir -p repo stage

# vsoma em 3 sabores: escalar, vetorial, vetorial + Zvbb (RVA23)
for v in "rv64gc:" "rv64gcv:+v" "rv64gcv_zvbb:+v,+zvbb"; do
  nome=${v%%:*}; feat=${v#*:}
  flags="$RF"; [ -n "$feat" ] && flags="$RF -C target-feature=$feat"
  VSOMA_BUILD=$nome RUSTFLAGS="$flags" cargo build -q --release --target $T --manifest-path vsoma/Cargo.toml --target-dir stage/target-$nome
  mkdir -p stage/vsoma-$nome/bin
  cp stage/target-$nome/$T/release/vsoma stage/vsoma-$nome/bin/
  printf '{"name":"vsoma","version":"1.0.0","description":"produto escalar int16 (benchmark da extensao V)","license":"MIT"}\n' > stage/vsoma-$nome/rvpkg.json
  $RVPM build stage/vsoma-$nome -o repo
done

# ola (binário) depende de ola-dados (noarch)
RUSTFLAGS="$RF" cargo build -q --release --target $T --manifest-path ola/Cargo.toml --target-dir stage/target-ola
mkdir -p stage/ola/bin stage/ola-dados/share/ola
cp stage/target-ola/$T/release/ola stage/ola/bin/
printf '{"name":"ola","version":"1.2.0","description":"diz ola","depends":["ola-dados>=1.0"]}\n' > stage/ola/rvpkg.json
echo "Olá do rvpm rodando em RISC-V!" > stage/ola-dados/share/ola/mensagem.txt
printf '{"name":"ola-dados","version":"1.0.0","description":"mensagens do ola"}\n' > stage/ola-dados/rvpkg.json
$RVPM build stage/ola -o repo
$RVPM build stage/ola-dados -o repo

$RVPM index repo --name exemplos
rm -rf stage
