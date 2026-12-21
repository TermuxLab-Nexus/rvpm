// Lê a mensagem do pacote ola-dados em <raiz>/share/ola/mensagem.txt
fn main() {
    let exe = std::env::current_exe().unwrap();
    let raiz = exe.parent().and_then(|p| p.parent()).unwrap();
    let msg = std::fs::read_to_string(raiz.join("share/ola/mensagem.txt"))
        .unwrap_or_else(|_| "(ola-dados não instalado)".into());
    println!("{}", msg.trim());
}
