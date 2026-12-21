# rvpm — gerenciador de pacotes para RISC-V

Escrito em Rust, binário estático (musl, ~1 MB, sem dependências no alvo).
A diferença para um gerenciador comum: **um pacote pode ter vários builds** (rv64gc, rv64gcv,
rv64gcv_zvbb...) e o rvpm lê as extensões da CPU e instala o mais otimizado que ela roda.

## Compilar

```sh
rustup target add riscv64gc-unknown-linux-musl
cargo build --release --target riscv64gc-unknown-linux-musl   # linker rust-lld em .cargo/config.toml
scp target/riscv64gc-unknown-linux-musl/release/rvpm placa:~/.local/bin/
```

No PC (x86) ele também roda, para criar pacotes/índices; para simular uma CPU use `--isa rv64gcv`.

## Uso

```sh
rvpm detect                         # ISA (interseção de todos os harts), VLEN, perfis RVA20/22/23
rvpm repo add meu http://host:8765  # http(s)://, file:// ou pasta
rvpm update                         # baixa os index.json
rvpm search [termo] | info PKG      # info mostra cada build: roda aqui / falta zvbb ...
rvpm install PKG [PKG>=1.2] [arquivo.rvpkg] [--dry-run] [--reinstall] [--force]
rvpm upgrade                        # versões novas E builds melhores para esta CPU
rvpm remove PKG | autoremove | list | files PKG | owner ARQ | verify
rvpm inspect binario                # lê Tag_RISCV_arch do ELF: que extensões ele exige
eval "$(rvpm env)"                  # PATH/LD_LIBRARY_PATH para ~/.rvpm
```

Raiz padrão: `~/.rvpm` (mude com `--root` ou `RVPM_ROOT`). Estado em `<raiz>/var/lib/rvpm/`.

## Criar pacotes e repositório

Uma pasta com `rvpkg.json` e os arquivos no layout final (`bin/`, `lib/`, `share/`...):

```json
{"name":"vsoma","version":"1.0.0","description":"...","depends":["libx>=1.0"],"license":"MIT"}
```

```sh
rvpm build pasta -o repo/     # isa omitida = descoberta pelos ELFs (.riscv.attributes)
rvpm index repo/ --name meu   # gera repo/index.json
python3 -m http.server -d repo 8765
```

O `build` recusa ELFs que não são RISC-V e recusa declarar uma ISA menor do que a que os
binários usam. O `install` confere SHA-256, caminhos perigosos, conflitos de arquivo e a ISA de
cada ELF antes de mover qualquer coisa para o lugar.

`exemplos/fazer-repo.sh` gera um repositório de teste: `vsoma` (3 builds) e `ola` → `ola-dados` (noarch).

## Medido na Orange Pi RV2 (SpacemiT X60, VLEN 256)

`rvpm detect`: RVA22U64 sim, RVA23U64 não (falta zvbb, zihintntl, zimop, zcmop, zcb, zfa, zawrs).
`vsoma` (produto escalar int16): build rv64gc 0,11–0,18 G/s, build rv64gcv 1,24–1,34 G/s.

## Limitações

- Sem assinatura de pacotes (só SHA-256 vindo do índice): use HTTPS ou rede confiável.
- Sem scripts pós-instalação. Perfis RVA são aproximados (só o que /proc/cpuinfo mostra).
- `-C target-feature=+v` ainda dá aviso de recurso instável no rustc.
