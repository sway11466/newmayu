//! `.mayu` を読み込んで、キーの割り当ての画面（doc/backlog.md feature-23）の表を表示する。
//! `--window` を付けると、フックを掛けずに画面だけを出す（見た目の確認用。キーの記録は動かない）。
//!
//! ```text
//! cargo run --example keytable -- path/to/dot.mayu [-Dシンボル…] [--scope キーマップ名] [--window]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use newmayu::config::parser;
use newmayu::keyboard;
use newmayu::keyedit::{self, Source};
use newmayu::keytable::Tab;

fn main() -> ExitCode {
    let mut root = None;
    let mut symbols = Vec::new();
    let mut scope = "Global".to_string();
    let mut window = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--scope" {
            scope = args.next().unwrap_or_default();
        } else if a == "--window" {
            window = true;
        } else if let Some(s) = a.strip_prefix("-D") {
            symbols.push(s.to_string());
        } else {
            root = Some(PathBuf::from(a));
        }
    }
    let Some(root) = root else {
        eprintln!("使い方: keytable <file.mayu> [-Dシンボル…] [--scope キーマップ名] [--window]");
        return ExitCode::FAILURE;
    };
    let source = Source {
        root,
        root_in_setting: true,
        symbols,
    };
    if window {
        let config = match parser::load(&source.root, true, &source.symbols) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };
        keyboard::set_config(&config, &source.root, true, &source.symbols);
        keyboard::show();
        // 窓のスレッドに任せる。終わるときは Ctrl-C
        loop {
            std::thread::park();
        }
    }
    for (tab, title) in [(Tab::Swap, "キー入替"), (Tab::Shortcut, "ショートカット")] {
        println!("== {title}（{scope}）");
        match keyedit::table(&source, &scope, tab, false) {
            Ok(rows) => {
                for r in rows {
                    println!(
                        "{} {:<16} -> {:<28} [{}] {}",
                        match (r.own, r.editable) {
                            (true, true) => "  ",
                            (true, false) => "R ",
                            (false, true) => " i",
                            (false, false) => "Ri",
                        },
                        r.lhs,
                        r.rhs,
                        r.place,
                        r.comment
                    );
                }
            }
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
