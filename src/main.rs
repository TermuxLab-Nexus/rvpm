mod elf;
mod fetch;
mod isa;
mod ops;
mod pkg;
mod store;
mod version;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use store::{Ctx, Db, RepoCfg};
use version::Dep;

#[derive(Parser)]
#[command(
    name = "rvpm",
    version,
    about = "Gerenciador de pacotes para RISC-V: lê as extensões da CPU (V, Zba, Zbb...) e instala o build mais otimizado que ela roda"
)]
struct Cli {
    /// Raiz da instalação (padrão: ~/.rvpm)
    #[arg(long, global = true, env = "RVPM_ROOT")]
    root: Option<PathBuf>,
    /// Finge outra CPU, ex.: rv64gc ou rv64gcv_zba_zbb (padrão: lê /proc/cpuinfo)
    #[arg(long, global = true, env = "RVPM_ISA")]
    isa: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Mostra a ISA da CPU, VLEN e os perfis RVA que ela cumpre
    Detect,
    /// Gerencia repositórios
    Repo {
        #[command(subcommand)]
        cmd: RepoCmd,
    },
    /// Baixa os índices de todos os repositórios
    Update,
    /// Procura pacotes (sem termo: lista todos)
    Search { termo: Option<String> },
    /// Detalhes de um pacote e quais builds rodam nesta CPU
    Info { pacote: String },
    /// Instala pacotes (nome, nome>=versão ou um arquivo .rvpkg)
    Install {
        #[arg(required = true)]
        pacotes: Vec<String>,
        /// Só mostra o plano
        #[arg(long)]
        dry_run: bool,
        /// Reinstala mesmo se já estiver instalado
        #[arg(long)]
        reinstall: bool,
        /// Ignora checagem de ISA e de arquivos existentes
        #[arg(long)]
        force: bool,
    },
    /// Remove pacotes
    Remove {
        #[arg(required = true)]
        pacotes: Vec<String>,
        /// Remove mesmo se outro pacote depender dele
        #[arg(long)]
        force: bool,
    },
    /// Remove dependências que nenhum pacote usa mais
    Autoremove,
    /// Atualiza tudo: versões novas e builds melhores para esta CPU
    Upgrade {
        #[arg(long)]
        dry_run: bool,
    },
    /// Lista os instalados
    List,
    /// Arquivos de um pacote instalado
    Files { pacote: String },
    /// Qual pacote é dono de um arquivo
    Owner { caminho: PathBuf },
    /// Confere o SHA-256 dos arquivos instalados
    Verify { pacotes: Vec<String> },
    /// Cria um .rvpkg a partir de uma pasta com rvpkg.json
    Build {
        dir: PathBuf,
        #[arg(short, long, default_value = ".")]
        out: PathBuf,
    },
    /// Gera index.json para uma pasta de .rvpkg (vira um repositório)
    Index {
        dir: PathBuf,
        #[arg(long, default_value = "repo")]
        name: String,
    },
    /// Mostra a ISA exigida por um binário ELF ou por um .rvpkg
    Inspect { arquivo: PathBuf },
    /// Imprime as variáveis de ambiente (use: eval "$(rvpm env)")
    Env,
}

#[derive(Subcommand)]
enum RepoCmd {
    /// Adiciona um repositório (URL http(s)://, file:// ou pasta)
    Add { nome: String, url: String },
    /// Remove um repositório
    Remove { nome: String },
    /// Lista os repositórios
    List,
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("erro: {e}");
        for c in e.chain().skip(1) {
            eprintln!("  causa: {c}");
        }
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let root = match cli.root {
        Some(r) => r,
        None => PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into())).join(".rvpm"),
    };
    let ctx = Ctx { root, isa_override: cli.isa };
    match cli.cmd {
        Cmd::Detect => detect(&ctx),
        Cmd::Repo { cmd } => repo(&ctx, cmd),
        Cmd::Update => {
            let _l = ctx.lock()?;
            let rs = store::repos(&ctx)?;
            if rs.is_empty() {
                bail!("nenhum repositório. Adicione um: rvpm repo add NOME URL");
            }
            for r in rs {
                match store::update_repo(&ctx, &r) {
                    Ok(i) => println!("{:<12} {} pacotes  ({})", r.name, i.packages.len(), r.url),
                    Err(e) => eprintln!("{:<12} FALHOU: {e:#}", r.name),
                }
            }
            Ok(())
        }
        Cmd::Search { termo } => search(&ctx, termo.as_deref().unwrap_or("")),
        Cmd::Info { pacote } => info(&ctx, &pacote),
        Cmd::Install { pacotes, dry_run, reinstall, force } => install(&ctx, &pacotes, dry_run, reinstall, force),
        Cmd::Remove { pacotes, force } => {
            let _l = ctx.lock()?;
            let mut db = Db::load(&ctx)?;
            for p in &pacotes {
                let users: Vec<String> = db.rdeps(p).into_iter().filter(|u| !pacotes.contains(u)).collect();
                if !users.is_empty() && !force {
                    bail!("{p} é usado por: {} (use --force)", users.join(", "));
                }
            }
            for p in &pacotes {
                ops::remove(&ctx, &mut db, p)?;
            }
            Ok(())
        }
        Cmd::Autoremove => {
            let _l = ctx.lock()?;
            let mut db = Db::load(&ctx)?;
            let o = ops::orphans(&db);
            if o.is_empty() {
                println!("nada a remover");
            }
            for p in o {
                ops::remove(&ctx, &mut db, &p)?;
            }
            Ok(())
        }
        Cmd::Upgrade { dry_run } => upgrade(&ctx, dry_run),
        Cmd::List => {
            let db = Db::load(&ctx)?;
            if db.packages.is_empty() {
                println!("nenhum pacote instalado em {}", ctx.root.display());
            }
            for p in db.packages.values() {
                println!(
                    "{:<20} {:<12} {:<28} {}{}",
                    p.name,
                    p.version,
                    p.isa,
                    p.repo,
                    if p.explicit { "" } else { "  [dependência]" }
                );
            }
            Ok(())
        }
        Cmd::Files { pacote } => {
            let db = Db::load(&ctx)?;
            let Some(p) = db.packages.get(&pacote) else { bail!("{pacote} não está instalado") };
            for f in &p.files {
                println!("{}{}", ctx.root.join(&f.path).display(), if f.kind == "dir" { "/" } else { "" });
            }
            Ok(())
        }
        Cmd::Owner { caminho } => {
            let db = Db::load(&ctx)?;
            let abs = std::fs::canonicalize(&caminho).unwrap_or(caminho.clone());
            let root = std::fs::canonicalize(&ctx.root).unwrap_or(ctx.root.clone());
            let rel = abs.strip_prefix(&root).unwrap_or(&caminho).to_string_lossy().to_string();
            match db.owner(&rel) {
                Some(p) => println!("{} pertence a {} {}", caminho.display(), p.name, p.version),
                None => bail!("nenhum pacote é dono de {}", caminho.display()),
            }
            Ok(())
        }
        Cmd::Verify { pacotes } => verify(&ctx, &pacotes),
        Cmd::Build { dir, out } => {
            println!("empacotando {}", dir.display());
            let p = pkg::build(&dir, &out)?;
            let i = pkg::read_pkginfo(&p)?;
            println!("-> {}  (ISA {}, {})", p.display(), i.isa, ops::human(std::fs::metadata(&p)?.len()));
            println!("   sha256 {}", pkg::sha256_file(&p)?);
            Ok(())
        }
        Cmd::Index { dir, name } => {
            let idx = pkg::make_index(&dir, &name)?;
            for p in &idx.packages {
                let b: Vec<&str> = p.builds.iter().map(|b| b.isa.as_str()).collect();
                println!("{:<20} {:<12} builds: {}", p.name, p.version, b.join(", "));
            }
            println!("-> {}", dir.join("index.json").display());
            Ok(())
        }
        Cmd::Inspect { arquivo } => inspect(&ctx, &arquivo),
        Cmd::Env => {
            let r = ctx.root.display();
            println!("export PATH=\"{r}/bin:$PATH\"");
            println!("export LD_LIBRARY_PATH=\"{r}/lib${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\"");
            println!("export MANPATH=\"{r}/share/man:${{MANPATH:-}}\"");
            Ok(())
        }
    }
}

fn detect(ctx: &Ctx) -> Result<()> {
    let h = ctx.host()?;
    if h.simulated {
        println!("CPU simulada (--isa / RVPM_ISA)");
    } else {
        println!("harts:   {}", h.harts);
        if let Some(u) = &h.uarch {
            println!("uarch:   {u}");
        }
    }
    println!("ISA:     {}", h.isa.short());
    if let Some(v) = h.vlen {
        println!("vetor:   VLEN = {v} bits ({} elementos de 32 bits por registrador)", v / 32);
    } else if h.isa.exts.contains("v") {
        println!("vetor:   V presente (VLEN desconhecido)");
    } else {
        println!("vetor:   sem extensão V");
    }
    for (nome, falta) in isa::profiles(&h.isa) {
        if falta.is_empty() {
            println!("perfil:  {nome:<9} sim");
        } else {
            println!("perfil:  {nome:<9} não (falta {})", falta.join(", "));
        }
    }
    let n_multi = h.isa.exts.iter().filter(|e| e.len() > 1).count();
    println!("extensões: {} ({} de várias letras, já com as implícitas)", h.isa.exts.len(), n_multi);
    Ok(())
}

fn repo(ctx: &Ctx, cmd: RepoCmd) -> Result<()> {
    let _l = ctx.lock()?;
    let mut rs = store::repos(ctx)?;
    match cmd {
        RepoCmd::Add { nome, url } => {
            version::check_name(&nome)?;
            let url = if !url.contains("://") {
                format!("file://{}", std::fs::canonicalize(&url)?.display())
            } else {
                url
            };
            rs.retain(|r| r.name != nome);
            let cfg = RepoCfg { name: nome.clone(), url };
            let idx = store::update_repo(ctx, &cfg)?;
            println!("repositório '{nome}' adicionado: {} pacotes", idx.packages.len());
            rs.push(cfg);
            store::save_repos(ctx, &rs)
        }
        RepoCmd::Remove { nome } => {
            let n = rs.len();
            rs.retain(|r| r.name != nome);
            if rs.len() == n {
                bail!("repositório '{nome}' não existe");
            }
            let _ = std::fs::remove_file(ctx.state().join("indexes").join(format!("{nome}.json")));
            store::save_repos(ctx, &rs)
        }
        RepoCmd::List => {
            for r in rs {
                println!("{:<12} {}", r.name, r.url);
            }
            Ok(())
        }
    }
}

fn search(ctx: &Ctx, termo: &str) -> Result<()> {
    let host = ctx.host()?;
    let repos = store::load_indexes(ctx)?;
    let db = Db::load(ctx)?;
    let t = termo.to_lowercase();
    let mut vistos = std::collections::BTreeSet::new();
    for r in &repos {
        for p in &r.index.packages {
            if !(p.name.contains(&t) || p.description.to_lowercase().contains(&t)) || !vistos.insert(p.name.clone()) {
                continue;
            }
            let marca = if db.packages.contains_key(&p.name) { "[instalado]" } else { "" };
            match store::best(&repos, &Dep { name: p.name.clone(), op: None }, &host.isa) {
                Ok(c) => println!("{:<20} {:<10} {:<24} {} {marca}", p.name, c.pkg.version, c.build.isa, p.description),
                Err(_) => println!("{:<20} {:<10} {:<24} {} {marca}", p.name, p.version, "(não roda aqui)", p.description),
            }
        }
    }
    Ok(())
}

fn info(ctx: &Ctx, nome: &str) -> Result<()> {
    let host = ctx.host()?;
    let repos = store::load_indexes(ctx)?;
    let db = Db::load(ctx)?;
    let escolhido = store::best(&repos, &Dep { name: nome.into(), op: None }, &host.isa).ok();
    let mut achou = false;
    for r in &repos {
        for p in r.index.packages.iter().filter(|p| p.name == nome) {
            achou = true;
            println!("{} {}  (repo {})", p.name, p.version, r.cfg.name);
            if !p.description.is_empty() {
                println!("  {}", p.description);
            }
            if !p.depends.is_empty() {
                println!("  depende de: {}", p.depends.join(", "));
            }
            if let Some(l) = &p.license {
                println!("  licença: {l}");
            }
            for b in &p.builds {
                let star = escolhido
                    .as_ref()
                    .map(|c| c.pkg.version == p.version && c.build.file == b.file && c.repo == r.cfg.name)
                    .unwrap_or(false);
                let st = match isa::score(&host.isa, &b.isa) {
                    Ok(_) if star => "roda aqui  <- escolhido".to_string(),
                    Ok(_) => "roda aqui".to_string(),
                    Err(m) => format!("não roda: falta {}", m.join(", ")),
                };
                println!("  {} {:<28} {:>9}  {}", if star { "*" } else { " " }, b.isa, ops::human(b.size), st);
            }
        }
    }
    if let Some(i) = db.packages.get(nome) {
        println!("instalado: {} [{}]", i.version, i.isa);
    }
    if !achou {
        bail!("pacote '{nome}' não encontrado");
    }
    Ok(())
}

fn run_plan(ctx: &Ctx, db: &mut Db, host: &isa::Isa, plan: &ops::Plan, force: bool) -> Result<()> {
    for (c, explicit) in &plan.items {
        print!("baixando {} [{}]... ", c.pkg.name, c.build.isa);
        let file = store::cached_download(ctx, c)?;
        print!("sha256 ok, instalando... ");
        ops::install_archive(ctx, db, host, &file, *explicit, &c.repo, force)?;
        println!("ok");
    }
    Ok(())
}

fn install(ctx: &Ctx, alvos: &[String], dry_run: bool, reinstall: bool, force: bool) -> Result<()> {
    let _l = ctx.lock()?;
    let host = ctx.host()?;
    let mut db = Db::load(ctx)?;
    let mut deps = Vec::new();
    for a in alvos {
        if a.ends_with(".rvpkg") {
            // arquivo local: confere dependências e instala direto
            let path = PathBuf::from(a);
            let i = pkg::read_pkginfo(&path)?;
            for d in &i.depends {
                let d = Dep::parse(d)?;
                if !db.packages.get(&d.name).map(|p| d.matches(&p.version)).unwrap_or(false) {
                    deps.push(d);
                }
            }
            if dry_run {
                println!("instalaria {} {} [{}] de {a}", i.name, i.version, i.isa);
                continue;
            }
            if !deps.is_empty() {
                let repos = store::load_indexes(ctx)?;
                let p = ops::plan(&repos, &db, &host.isa, &deps, false)?;
                ops::print_plan(&p, &db);
                run_plan(ctx, &mut db, &host.isa, &p, force)?;
                deps.clear();
            }
            let i = ops::install_archive(ctx, &mut db, &host.isa, &path, true, "local", force)?;
            println!("instalado {} {} [{}]", i.name, i.version, i.isa);
        } else {
            deps.push(Dep::parse(a)?);
        }
    }
    if deps.is_empty() {
        return Ok(());
    }
    let repos = store::load_indexes(ctx)?;
    if repos.is_empty() {
        bail!("nenhum repositório com índice. Use `rvpm repo add` e `rvpm update`.");
    }
    let plan = ops::plan(&repos, &db, &host.isa, &deps, reinstall)?;
    if plan.items.is_empty() {
        println!("tudo já instalado (use --reinstall para forçar)");
        return Ok(());
    }
    println!("CPU: {}", host.isa.short());
    ops::print_plan(&plan, &db);
    if dry_run {
        return Ok(());
    }
    run_plan(ctx, &mut db, &host.isa, &plan, force)?;
    let bin = ctx.root.join("bin");
    if bin.exists() && !std::env::var("PATH").unwrap_or_default().split(':').any(|p| std::path::Path::new(p) == bin) {
        println!("dica: coloque {} no PATH:  eval \"$(rvpm env)\"", bin.display());
    }
    Ok(())
}

fn upgrade(ctx: &Ctx, dry_run: bool) -> Result<()> {
    let _l = ctx.lock()?;
    let host = ctx.host()?;
    let mut db = Db::load(ctx)?;
    let repos = store::load_indexes(ctx)?;
    let mut alvos = Vec::new();
    for p in db.packages.values() {
        let Ok(c) = store::best(&repos, &Dep { name: p.name.clone(), op: None }, &host.isa) else { continue };
        let mais_nova = version::cmp(&c.pkg.version, &p.version) == std::cmp::Ordering::Greater;
        let atual = isa::score(&host.isa, &p.isa).unwrap_or(0);
        let build_melhor = c.pkg.version == p.version && c.build.isa != p.isa && c.score > atual;
        if mais_nova || build_melhor {
            if build_melhor {
                println!("{}: build melhor para esta CPU: {} -> {}", p.name, p.isa, c.build.isa);
            }
            alvos.push(Dep { name: p.name.clone(), op: Some(("=".into(), c.pkg.version.clone())) });
        }
    }
    if alvos.is_empty() {
        println!("tudo atualizado");
        return Ok(());
    }
    let plan = ops::plan(&repos, &db, &host.isa, &alvos, true)?;
    ops::print_plan(&plan, &db);
    if dry_run {
        return Ok(());
    }
    // no upgrade ninguém vira "explícito" por acaso: install_archive preserva o valor antigo
    let plan = ops::Plan { items: plan.items.into_iter().map(|(c, _)| (c, false)).collect() };
    run_plan(ctx, &mut db, &host.isa, &plan, false)
}

fn verify(ctx: &Ctx, nomes: &[String]) -> Result<()> {
    let db = Db::load(ctx)?;
    let mut ruins = 0;
    for p in db.packages.values().filter(|p| nomes.is_empty() || nomes.contains(&p.name)) {
        let mut prob = 0;
        for f in &p.files {
            let full = ctx.root.join(&f.path);
            if fs_missing(&full) {
                println!("{}: FALTA {}", p.name, full.display());
                prob += 1;
            } else if let Some(sha) = &f.sha256 {
                if &pkg::sha256_file(&full)? != sha {
                    println!("{}: ALTERADO {}", p.name, full.display());
                    prob += 1;
                }
            }
        }
        if prob == 0 {
            println!("{:<20} ok ({} arquivos)", p.name, p.files.len());
        }
        ruins += prob;
    }
    if ruins > 0 {
        bail!("{ruins} problema(s) encontrados");
    }
    Ok(())
}

fn fs_missing(p: &std::path::Path) -> bool {
    std::fs::symlink_metadata(p).is_err()
}

fn inspect(ctx: &Ctx, arquivo: &std::path::Path) -> Result<()> {
    let host = ctx.host().ok();
    if arquivo.extension().and_then(|e| e.to_str()) == Some("rvpkg") {
        let i = pkg::read_pkginfo(arquivo)?;
        println!("{}", serde_json::to_string_pretty(&i)?);
        if let Some(h) = &host {
            match isa::score(&h.isa, &i.isa) {
                Ok(_) => println!("roda nesta CPU"),
                Err(m) => println!("NÃO roda nesta CPU: falta {}", m.join(", ")),
            }
        }
        return Ok(());
    }
    let data = std::fs::read(arquivo)?;
    let Some(e) = elf::parse(&data) else { bail!("{} não é ELF", arquivo.display()) };
    println!("ELF{}  máquina {} ({})", e.bits, elf::machine_name(e.machine), e.machine);
    if e.machine != elf::EM_RISCV {
        return Ok(());
    }
    println!("float ABI: {}   RVC: {}", e.float_abi(), if e.flags & 1 != 0 { "sim" } else { "não" });
    match &e.arch {
        Some(a) => {
            let req = isa::Isa::parse(a)?;
            println!("Tag_RISCV_arch: {a}");
            println!("exige: {}", req.short());
            if let Some(h) = &host {
                let m = h.isa.missing(&req);
                if m.is_empty() {
                    println!("roda nesta CPU");
                } else {
                    println!("NÃO roda nesta CPU: falta {}", m.join(", "));
                }
            }
        }
        None => println!("sem .riscv.attributes (ISA exigida desconhecida)"),
    }
    Ok(())
}
