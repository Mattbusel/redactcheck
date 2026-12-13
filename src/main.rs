use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let strict = args.iter().any(|a| a == "--strict");
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if files.is_empty() {
        eprintln!("usage: redactcheck [--strict] <file.pdf|dir>...");
        std::process::exit(2);
    }
    let mut paths = Vec::new();
    for f in files {
        let p = Path::new(f);
        if p.is_dir() {
            let mut v: Vec<_> = std::fs::read_dir(p).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("pdf")).unwrap_or(false)).collect();
            v.sort();
            paths.extend(v);
        } else {
            paths.push(p.to_path_buf());
        }
    }
    let mut fail = false;
    for p in paths {
        let bytes = std::fs::read(&p).expect("read");
        let rep = redactcheck::analyze(&bytes);
        if rep.verdict(strict).0 != "PASS" { fail = true; }
        println!("{}\t{}", p.display(), rep.to_json(strict));
    }
    std::process::exit(if fail { 1 } else { 0 });
}
