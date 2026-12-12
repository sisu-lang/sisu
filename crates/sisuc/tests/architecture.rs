//! The compiler's modules depend on each other in pipeline order: a top-level module of `src/`
//! uses only the modules of its own layer and of earlier layers. The test reads the source with
//! `syn` from `lib.rs` through each `mod` item, and skips the items under `#[cfg(test)]`. It also
//! checks each field count that `docs/register.md` gives for a struct. It checks that the compiler
//! turns on no feature in a package that the runtime archives link. It also checks that the codegen
//! tests optimize a module only at the level that built it. It also caps `TypeKind::Infer`
//! matches outside `check/infer` and wildcard arms in `match` expressions over `TypeKind` inside
//! `check/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use syn::visit::{self, Visit};

/// The top-level modules of `src/`, in pipeline order: the shared modules first, then the stages
/// and the IR modules they share, then the modules that run the stages, then the fuzz modules.
/// `crate` names the items of `lib.rs`.
const LAYERS: &[&[&str]] = &[
    &["source", "symbol", "graph", "diagnostic"],
    &["lexer"],
    &["ast"],
    &["parser"],
    // `types` names the ids of `tir`, and `tir` holds types.
    &["tir", "types"],
    &["lang", "conformance", "payload_limit"],
    &["check"],
    &["mono"],
    &["mir"],
    &["codegen"],
    &["link"],
    &["crate", "front_end", "timings", "report", "run", "args"],
    &["fuzz", "fuzz_program", "generate"],
];

/// The uses of a later layer that stay, as `(user, used, reason)`. The list holds no entry that
/// no use needs.
const BACK_EDGES: &[(&str, &str, &str)] = &[
    (
        "check",
        "front_end",
        "front_end builds the prelude program once, and each check reads it",
    ),
    (
        "diagnostic",
        "conformance",
        "the registry quotes the choice depth limit that conformance owns",
    ),
    (
        "diagnostic",
        "payload_limit",
        "the registry quotes the payload limit that payload_limit owns",
    ),
    (
        "codegen",
        "crate",
        "`STACK_SIZE` is the one item of the crate root that codegen uses. It stays there, where \
         `main.rs` and the fuzz targets read it as `sisuc::STACK_SIZE`; the scheduler gives it to \
         its workers",
    ),
    (
        "link",
        "crate",
        "`Allocator` is a command-line choice in lib.rs, and link picks the runtime by it",
    ),
];

fn layer(module: &str) -> Option<usize> {
    LAYERS.iter().position(|layer| layer.contains(&module))
}

fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|arg| arg == "test")
    })
}

/// The top-level modules each top-level module uses, from one file. `module` is the path of the
/// module that the visitor is in, from the crate root; `top` is the modules `lib.rs` declares.
struct Uses<'a> {
    file: &'a Path,
    module: Vec<String>,
    top: &'a [String],
    /// `(user, used)` to the first file that has the use.
    edges: &'a mut BTreeMap<(String, String), PathBuf>,
    /// Out-of-line `mod name;` items, as the module path and the file that declares them.
    pending: Vec<(Vec<String>, PathBuf)>,
}

impl Uses<'_> {
    /// Records the use of `path`, written in the current module, when it leaves its top-level
    /// module.
    fn record(&mut self, path: &[String]) {
        let mut at = self.module.clone();
        let mut rest = path;
        match rest.first().map(String::as_str) {
            Some("crate") => {
                at.clear();
                rest = &rest[1..];
            }
            Some("self" | "super") => {
                while let Some(first) = rest.first() {
                    match first.as_str() {
                        "self" => {}
                        "super" => {
                            at.pop();
                        }
                        _ => break,
                    }
                    rest = &rest[1..];
                }
            }
            // A bare path names a module only in `lib.rs`; elsewhere it starts at a local name.
            _ if !self.module.is_empty() => return,
            _ => {}
        }
        let target = match at.first() {
            Some(top) => top.clone(),
            // A path to the root itself, such as `use crate as c;` or `use crate::*;`, uses it all.
            None => match rest.first() {
                Some(name) if self.top.contains(name) => name.clone(),
                _ => "crate".to_owned(),
            },
        };
        let user = self
            .module
            .first()
            .map_or("crate", String::as_str)
            .to_owned();
        if user != target {
            self.edges
                .entry((user, target))
                .or_insert_with(|| self.file.to_owned());
        }
    }

    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.use_path(prefix, &name.ident),
            syn::UseTree::Rename(rename) => self.use_path(prefix, &rename.ident),
            syn::UseTree::Glob(_) => self.record(prefix),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.use_tree(prefix, tree);
                }
            }
        }
    }

    fn use_path(&mut self, prefix: &[String], ident: &syn::Ident) {
        let mut path = prefix.to_vec();
        path.push(ident.to_string());
        self.record(&path);
    }
}

impl<'ast> Visit<'ast> for Uses<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if let syn::Item::ExternCrate(i) = item
            && i.ident == "self"
        {
            // The paths through the alias are bare, so the test cannot see them.
            panic!(
                "{} should write `crate::`, not an `extern crate self` alias",
                self.file.display()
            );
        }
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.module.push(item.ident.to_string());
        match &item.content {
            Some(_) => visit::visit_item_mod(self, item),
            None => self
                .pending
                .push((self.module.clone(), self.file.to_owned())),
        }
        self.module.pop();
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !is_test(&field.attrs) {
            visit::visit_field(self, field);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        // A `pub use` in lib.rs is the crate's interface, for the fuzz targets, not a use.
        let interface = self.module.is_empty() && matches!(item.vis, syn::Visibility::Public(_));
        if !interface {
            self.use_tree(&mut Vec::new(), &item.tree);
        }
    }

    // shortcut: the test does not read a path inside a macro's tokens. It also does not see a
    // method that an inherent `impl` in another module adds. Parse the tokens, or map each impl to
    // its module, if a use hides there.
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        if segments.len() > 1 {
            self.record(&segments);
        }
        visit::visit_path(self, path);
    }
}

/// The file of the out-of-line module `name`, declared in `parent`.
fn module_file(parent: &Path, name: &str) -> PathBuf {
    let stem = parent.file_stem().and_then(|s| s.to_str());
    let dir = parent
        .parent()
        .expect("a source file should have a directory");
    let dir = match stem {
        Some("lib" | "mod") => dir.to_owned(),
        _ => dir.join(stem.expect("a source file name should be UTF-8")),
    };
    let flat = dir.join(format!("{name}.rs"));
    if flat.exists() {
        flat
    } else {
        dir.join(name).join("mod.rs")
    }
}

fn source(path: &Path) -> syn::File {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", path.display()));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("{} should parse: {e}", path.display()))
}

fn lib() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")
}

/// The top-level modules that `lib.rs` declares, outside test code.
fn top_modules() -> Vec<String> {
    source(&lib())
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Mod(m) if m.content.is_none() && !is_test(&m.attrs) => {
                Some(m.ident.to_string())
            }
            _ => None,
        })
        .collect()
}

/// Every use of one top-level module by another, outside test code, with the first file that has
/// it.
fn uses() -> BTreeMap<(String, String), PathBuf> {
    let top = top_modules();
    let mut edges = BTreeMap::new();
    let mut files = vec![(Vec::new(), lib())];
    while let Some((module, file)) = files.pop() {
        let ast = source(&file);
        let mut uses = Uses {
            file: &file,
            module,
            top: &top,
            edges: &mut edges,
            pending: Vec::new(),
        };
        uses.visit_file(&ast);
        let pending = uses.pending;
        for (module, parent) in pending {
            let name = module.last().expect("a module path should not be empty");
            let path = module_file(&parent, name);
            files.push((module, path));
        }
    }
    edges
}

/// GIVEN the top-level modules that lib.rs declares
/// WHEN each one is looked up in `LAYERS`
/// THEN each module has one layer, and each layer names a real module
#[test]
fn module_layers_should_name_each_top_level_module_once() {
    let top = top_modules();
    let names: Vec<&str> = LAYERS
        .iter()
        .flat_map(|layer| layer.iter().copied())
        .collect();
    let missing: Vec<&String> = top.iter().filter(|m| layer(m).is_none()).collect();
    let extra: Vec<&&str> = names
        .iter()
        .filter(|name| **name != "crate" && !top.iter().any(|m| m == *name))
        .collect();
    let twice: Vec<&&str> = names
        .iter()
        .enumerate()
        .filter(|(i, name)| names[..*i].contains(name))
        .map(|(_, name)| name)
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty() && twice.is_empty(),
        "LAYERS should name each module of lib.rs once: missing {missing:?}, not a module \
         {extra:?}, twice {twice:?}"
    );
}

/// GIVEN every use of one top-level module by another, outside test code
/// WHEN each use is compared with the layers and the kept back edges
/// THEN no use goes to a later layer, except the kept ones
#[test]
fn modules_should_use_only_their_own_and_earlier_layers() {
    let edges = uses();
    let back: Vec<String> = edges
        .iter()
        .filter(|((user, used), _)| {
            layer(used) > layer(user) && !BACK_EDGES.iter().any(|(u, d, _)| u == user && d == used)
        })
        .map(|((user, used), file)| format!("{user} uses {used} in {}", file.display()))
        .collect();
    assert!(
        back.is_empty(),
        "a module should use only its own layer and earlier ones; move the item, or add a \
         BACK_EDGES entry with a reason:\n{}",
        back.join("\n")
    );
}

/// GIVEN every use of one top-level module by another, outside test code
/// WHEN each `BACK_EDGES` entry is looked up in those uses
/// THEN each entry names a use that the code still has
#[test]
fn back_edges_should_each_name_a_use_that_remains() {
    let edges = uses();
    let stale: Vec<String> = BACK_EDGES
        .iter()
        .filter(|(u, d, _)| !edges.contains_key(&((*u).to_owned(), (*d).to_owned())))
        .map(|(u, d, _)| format!("{u} -> {d}"))
        .collect();
    assert!(
        stale.is_empty(),
        "each BACK_EDGES entry should still be used; delete these: {stale:?}"
    );
}

/// The named fields of the struct at `path`, such as `check::Body`: the modules from `lib.rs`,
/// then the struct, at the top of its module's file.
fn field_count(path: &str) -> usize {
    let (modules, name) = path
        .rsplit_once("::")
        .unwrap_or_else(|| panic!("`{path}` should name a module and a struct"));
    let file = modules
        .split("::")
        .fold(lib(), |file, module| module_file(&file, module));
    source(&file)
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Struct(s) if s.ident == name => Some(s.fields.len()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{} should define struct `{name}`", file.display()))
}

/// GIVEN each row of docs/register.md that says a struct holds "in N fields"
/// WHEN the struct that its Where cell names is read with `syn`
/// THEN the struct has N fields, so a new field updates the row in the same change
#[test]
fn register_field_counts_should_match_their_structs() {
    let register = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/register.md");
    let text = fs::read_to_string(&register).expect("docs/register.md should be readable");
    let mut rows = 0;
    let mut wrong = Vec::new();
    for line in text.lines().filter(|line| line.starts_with('|')) {
        let Some((_, after)) = line.split_once(" in ") else {
            continue;
        };
        let Some((count, _)) = after.split_once(" fields") else {
            continue;
        };
        let Ok(count) = count.parse::<usize>() else {
            continue;
        };
        let place = line.split('|').nth(2).unwrap_or_default().trim();
        let path = place.trim_matches('`');
        rows += 1;
        let found = field_count(path);
        if found != count {
            wrong.push(format!(
                "`{path}`: the row says {count}, the struct has {found}"
            ));
        }
    }
    assert!(
        rows > 0,
        "docs/register.md should have a row with \"in N fields\""
    );
    assert!(
        wrong.is_empty(),
        "correct the field count in docs/register.md:\n{}",
        wrong.join("\n")
    );
}

/// Each package that `cargo tree` reaches through normal dependencies with `args`, on each target
/// that Sisu supports, with the features that it resolves to. A package of another target, such as
/// `windows-sys` under `stacker`, is never in a compiled program.
fn resolved_features(args: &[&str]) -> BTreeMap<String, String> {
    let out = Command::new(env!("CARGO"))
        .args(["tree", "--offline", "--locked", "--color", "never"])
        .args(["--target", "x86_64-unknown-linux-gnu"])
        .args(["--target", "aarch64-unknown-linux-gnu"])
        .args(["--target", "aarch64-apple-darwin"])
        .args(["-e", "normal"])
        .args(["--prefix", "none", "-f", "{p}|{f}"])
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo should start");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cargo tree failed: {stderr}");
    String::from_utf8(out.stdout)
        .expect("cargo tree should print UTF-8")
        .lines()
        .filter_map(|line| line.trim_end_matches(" (*)").split_once('|'))
        .map(|(package, features)| (package.to_string(), features.to_string()))
        .collect()
}

/// GIVEN the runtime packages, resolved alone and with the whole workspace
/// WHEN `cargo tree` prints the features of each package they reach
/// THEN each package has the same features both times
///
/// `make build` builds the runtime archives and `sisuc` in one cargo run, so a feature that
/// `sisuc` turns on in a package they share reaches each compiled program. The tests build the
/// archives alone (`scripts/build-runtime.sh`), so no other test sees it.
#[test]
fn runtime_archives_should_get_no_feature_from_the_compiler() {
    let alone = resolved_features(&["-p", "sisu-runtime-mimalloc", "-p", "sisu-runtime-system"]);
    let workspace = resolved_features(&["--workspace"]);
    for (package, features) in &alone {
        assert_eq!(workspace.get(package), Some(features), "{package}");
    }
}

/// The functions of a file that name `optimize`, by name, once for each use. A use is a call, a
/// function pointer, or either one in the arguments of a macro such as `assert!`. The visitor keeps
/// the name of the function it is in.
#[derive(Default)]
struct OptimizeCalls {
    inside: Vec<String>,
    callers: Vec<String>,
}

impl<'ast> Visit<'ast> for OptimizeCalls {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.inside.push(item.sig.ident.to_string());
        visit::visit_item_fn(self, item);
        self.inside.pop();
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        if path
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "optimize")
        {
            self.callers
                .push(self.inside.last().cloned().unwrap_or_default());
        }
        visit::visit_expr_path(self, path);
    }

    // `syn` keeps the body of a macro as tokens, so the default visitor does not see a call in
    // `assert!(optimize(..).is_ok())`. A body that is not a list of expressions is not read.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = mac.parse_body_with(parser) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
        visit::visit_macro(self, mac);
    }
}

/// The functions of `file` that name `optimize`, once for each use.
fn optimize_callers(file: &syn::File) -> Vec<String> {
    let mut calls = OptimizeCalls::default();
    calls.visit_file(file);
    calls.callers
}

/// GIVEN the codegen tests in `src/codegen/tests.rs`, which build a module at an `OptLevel`
/// WHEN each use of `optimize` is looked up in the syntax tree
/// THEN only `optimized_after` uses it, which builds and optimizes at one `level`. Codegen
/// writes different IR at each level, so a module built at `-O0` and optimized at `-O2` is IR that
/// `sisu -O2` never makes. A walk of the syntax tree stands in for an API that hides `optimize`:
/// `tests.rs` reads it through `use super::*`, and a glob import cannot be hidden. The walk does
/// not see `optimize` under another name, or a direct call of `run_passes`.
#[test]
fn codegen_tests_should_call_optimize_only_in_optimized_after() {
    let ast = source(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/codegen/tests.rs"));
    assert_eq!(
        optimize_callers(&ast),
        ["optimized_after"],
        "build each module that a test optimizes with `optimized_at` or `optimized_after`"
    );
}

/// GIVEN tests that use `optimize` in a call, in a function pointer, and in the arguments of
/// `assert!` and of `assert_eq!` inside a closure
/// WHEN the guard looks up each use of `optimize`
/// THEN it finds each one in the function that holds it
#[test]
fn the_optimize_guard_should_find_each_use_of_optimize() {
    let file = syn::parse_file(
        "fn call() { optimize(&m, &t, level, None).expect(\"ok\"); }
         fn pointer() { let f = optimize; }
         fn in_assert() { assert!(optimize(&m, &t, level, None).is_ok()); }
         fn in_closure() { let g = || assert_eq!(super::optimize(&m, &t, level, None), Ok(())); }
         fn clean() { optimized_at(&c, \"fn main() {}\", level); }",
    )
    .expect("the probe should parse");
    assert_eq!(
        optimize_callers(&file),
        ["call", "pointer", "in_assert", "in_closure"]
    );
}

/// The non-test module files reachable from `seeds`, as `/`-joined paths relative to `root`
/// paired with their parsed syntax trees.
fn non_test_files(root: &Path, seeds: &[PathBuf]) -> Vec<(String, syn::File)> {
    let mut files = Vec::new();
    let mut stack = seeds.to_vec();
    while let Some(path) = stack.pop() {
        let ast = source(&path);
        for item in &ast.items {
            if let syn::Item::Mod(m) = item
                && m.content.is_none()
                && !is_test(&m.attrs)
            {
                stack.push(module_file(&path, &m.ident.to_string()));
            }
        }
        let relative = path
            .strip_prefix(root)
            .expect("a file under `src` should have a path under `src`")
            .to_string_lossy()
            .replace('\\', "/");
        files.push((relative, ast));
    }
    files
}

fn item_attrs(item: &syn::Item) -> Option<&[syn::Attribute]> {
    match item {
        syn::Item::Const(i) => Some(&i.attrs),
        syn::Item::Enum(i) => Some(&i.attrs),
        syn::Item::Fn(i) => Some(&i.attrs),
        syn::Item::ForeignMod(i) => Some(&i.attrs),
        syn::Item::Impl(i) => Some(&i.attrs),
        syn::Item::Macro(i) => Some(&i.attrs),
        syn::Item::Mod(i) => Some(&i.attrs),
        syn::Item::Static(i) => Some(&i.attrs),
        syn::Item::Struct(i) => Some(&i.attrs),
        syn::Item::Trait(i) => Some(&i.attrs),
        syn::Item::TraitAlias(i) => Some(&i.attrs),
        syn::Item::Type(i) => Some(&i.attrs),
        syn::Item::Union(i) => Some(&i.attrs),
        syn::Item::Use(i) => Some(&i.attrs),
        _ => None,
    }
}

fn impl_item_attrs(item: &syn::ImplItem) -> Option<&[syn::Attribute]> {
    match item {
        syn::ImplItem::Const(i) => Some(&i.attrs),
        syn::ImplItem::Fn(i) => Some(&i.attrs),
        syn::ImplItem::Macro(i) => Some(&i.attrs),
        syn::ImplItem::Type(i) => Some(&i.attrs),
        _ => None,
    }
}

fn trait_item_attrs(item: &syn::TraitItem) -> Option<&[syn::Attribute]> {
    match item {
        syn::TraitItem::Const(i) => Some(&i.attrs),
        syn::TraitItem::Fn(i) => Some(&i.attrs),
        syn::TraitItem::Macro(i) => Some(&i.attrs),
        syn::TraitItem::Type(i) => Some(&i.attrs),
        _ => None,
    }
}

fn stmt_attrs(stmt: &syn::Stmt) -> Option<&[syn::Attribute]> {
    match stmt {
        syn::Stmt::Local(local) => Some(&local.attrs),
        syn::Stmt::Macro(mac) => Some(&mac.attrs),
        syn::Stmt::Item(item) => item_attrs(item),
        syn::Stmt::Expr(expr, _) => expr_attrs(expr),
    }
}

fn expr_attrs(expr: &syn::Expr) -> Option<&[syn::Attribute]> {
    match expr {
        syn::Expr::Block(e) => Some(&e.attrs),
        syn::Expr::Call(e) => Some(&e.attrs),
        syn::Expr::Closure(e) => Some(&e.attrs),
        syn::Expr::If(e) => Some(&e.attrs),
        syn::Expr::Let(e) => Some(&e.attrs),
        syn::Expr::Loop(e) => Some(&e.attrs),
        syn::Expr::Macro(e) => Some(&e.attrs),
        syn::Expr::Match(e) => Some(&e.attrs),
        syn::Expr::MethodCall(e) => Some(&e.attrs),
        syn::Expr::Path(e) => Some(&e.attrs),
        syn::Expr::Struct(e) => Some(&e.attrs),
        syn::Expr::While(e) => Some(&e.attrs),
        _ => None,
    }
}

const WRITE_BACK_UNREACHABLE: &str = "the checker's write_back should leave no inference variable";

fn is_write_back_unreachable(expr: &syn::Expr) -> bool {
    let mac = match expr {
        syn::Expr::Macro(m) => &m.mac,
        syn::Expr::Block(block) if block.block.stmts.len() == 1 => match &block.block.stmts[0] {
            syn::Stmt::Expr(syn::Expr::Macro(m), None) => &m.mac,
            syn::Stmt::Macro(m) => &m.mac,
            _ => return false,
        },
        _ => return false,
    };
    if mac
        .path
        .segments
        .last()
        .is_none_or(|seg| seg.ident != "unreachable")
    {
        return false;
    }
    let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
    let Ok(args) = mac.parse_body_with(parser) else {
        return false;
    };
    matches!(
        args.first(),
        Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(text),
            ..
        })) if text.value().contains(WRITE_BACK_UNREACHABLE)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenSep {
    None,
    ColonColon,
    Dot,
}

#[derive(Default)]
struct InferMatches {
    aliases: Vec<String>,
    infer_aliases: Vec<String>,
    count: usize,
}

impl InferMatches {
    fn is_type_kind_infer(&self, path: &syn::Path) -> bool {
        if path.segments.len() == 1 {
            let name = path.segments[0].ident.to_string();
            return self.infer_aliases.iter().any(|alias| alias == &name);
        }
        let mut rev = path.segments.iter().rev();
        let Some(last) = rev.next() else {
            return false;
        };
        if last.ident != "Infer" {
            return false;
        }
        let Some(owner) = rev.next() else {
            return false;
        };
        let is_ast = rev.next().is_some_and(|prev| prev.ident == "ast");
        let owner_name = owner.ident.to_string();
        !is_ast && (owner_name == "TypeKind" || self.aliases.iter().any(|a| a == &owner_name))
    }

    fn record_path(&mut self, path: &syn::Path) {
        if self.is_type_kind_infer(path) {
            self.count += 1;
        }
    }

    fn count_macro_tokens(&mut self, input: syn::parse::ParseStream<'_>) -> syn::Result<()> {
        let mut prev2: Option<String> = None;
        let mut prev1: Option<String> = None;
        let mut after_sep = TokenSep::None;
        while !input.is_empty() {
            if input.peek(syn::token::Paren) {
                let inner;
                syn::parenthesized!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::token::Brace) {
                let inner;
                syn::braced!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::token::Bracket) {
                let inner;
                syn::bracketed!(inner in input);
                self.count_macro_tokens(&inner)?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            } else if input.peek(syn::Token![::]) {
                let _: syn::Token![::] = input.parse()?;
                after_sep = TokenSep::ColonColon;
            } else if input.peek(syn::Token![.]) {
                let _: syn::Token![.] = input.parse()?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::Dot;
            } else if input.peek(syn::Ident) {
                let ident: syn::Ident = input.parse()?;
                let name = ident.to_string();
                match after_sep {
                    TokenSep::ColonColon => {
                        let is_owner = prev1.as_deref().is_some_and(|owner| {
                            owner == "TypeKind" || self.aliases.iter().any(|a| a == owner)
                        });
                        if name == "Infer" && is_owner && prev2.as_deref() != Some("ast") {
                            self.count += 1;
                        }
                        prev2 = prev1.take();
                        prev1 = Some(name);
                    }
                    TokenSep::Dot => {
                        prev2 = None;
                        prev1 = Some(name);
                    }
                    TokenSep::None => {
                        if !input.peek(syn::Token![::])
                            && self.infer_aliases.iter().any(|alias| alias == &name)
                        {
                            self.count += 1;
                        }
                        prev2 = None;
                        prev1 = Some(name);
                    }
                }
                after_sep = TokenSep::None;
            } else {
                input.step(|cursor| {
                    cursor
                        .token_tree()
                        .map(|(_, rest)| ((), rest))
                        .ok_or_else(|| cursor.error("unexpected end of macro tokens"))
                })?;
                prev2 = None;
                prev1 = None;
                after_sep = TokenSep::None;
            }
        }
        Ok(())
    }
}

impl<'ast> Visit<'ast> for InferMatches {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if !trait_item_attrs(item).is_some_and(is_test) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !is_test(&field.attrs) {
            visit::visit_field(self, field);
        }
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if !stmt_attrs(stmt).is_some_and(is_test) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !expr_attrs(expr).is_some_and(is_test) {
            visit::visit_expr(self, expr);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let saved_aliases = self.aliases.len();
        let saved_infer = self.infer_aliases.len();
        visit::visit_item_mod(self, item);
        self.aliases.truncate(saved_aliases);
        self.infer_aliases.truncate(saved_infer);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let saved_aliases = self.aliases.len();
        let saved_infer = self.infer_aliases.len();
        visit::visit_block(self, block);
        self.aliases.truncate(saved_aliases);
        self.infer_aliases.truncate(saved_infer);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if is_type_kind_type(&item.ty, &self.aliases) {
            self.aliases.push(item.ident.to_string());
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut ignored = false;
        collect_type_kind_aliases(
            &item.tree,
            false,
            false,
            &mut self.aliases,
            &mut self.infer_aliases,
            &mut ignored,
        );
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if is_write_back_unreachable(&arm.body) && !matches!(arm.pat, syn::Pat::Guard(_)) {
            return;
        }
        visit::visit_arm(self, arm);
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.record_path(&expr.path);
        visit::visit_expr_path(self, expr);
    }

    fn visit_pat_tuple_struct(&mut self, pat: &'ast syn::PatTupleStruct) {
        self.record_path(&pat.path);
        visit::visit_pat_tuple_struct(self, pat);
    }

    fn visit_pat_struct(&mut self, pat: &'ast syn::PatStruct) {
        self.record_path(&pat.path);
        visit::visit_pat_struct(self, pat);
    }

    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        self.record_path(&expr.path);
        visit::visit_expr_struct(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        syn::parse::Parser::parse2(
            |input: syn::parse::ParseStream<'_>| self.count_macro_tokens(input),
            mac.tokens.clone(),
        )
        .expect("macro tokens should parse as token trees");
        visit::visit_macro(self, mac);
    }
}

/// Counts `TypeKind::Infer` uses in non-test syntax items of `file`, excluding `write_back`
/// `unreachable!` arms.
fn count_infer_matches(file: &syn::File) -> usize {
    let mut visitor = InferMatches::default();
    visitor.visit_file(file);
    visitor.count
}

/// The non-test files of `src/` outside `check/infer.rs` and `check/infer/` that use
/// `TypeKind::Infer` in code, with how many times each file uses it.
fn infer_matches() -> BTreeMap<String, usize> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    for (file, parsed) in non_test_files(&root, &[lib(), root.join("main.rs")]) {
        if file == "check/infer.rs" || file.starts_with("check/infer/") {
            continue;
        }
        let count = count_infer_matches(&parsed);
        if count > 0 {
            found.insert(file, count);
        }
    }
    found
}

fn check_infer_matches(found: &BTreeMap<String, usize>, allowed: &[(&str, usize)]) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut files: Vec<&str> = found.keys().map(String::as_str).collect();
    files.extend(allowed.iter().map(|&(file, _)| file));
    files.sort_unstable();
    files.dedup();
    for file in files {
        let limit = allowed
            .iter()
            .find_map(|&(name, n)| (name == file).then_some(n))
            .unwrap_or(0);
        let now = found.get(file).copied().unwrap_or(0);
        if now > limit {
            wrong.push(format!(
                "`{file}` has {now} `TypeKind::Infer`, the row says {limit}: resolve a body type \
                 in `resolve_local` or `close`, or use `check::infer::nominal` inside `check/` to \
                 match a nominal head, instead of matching it here"
            ));
        } else if now == 0 {
            wrong.push(format!("`{file}` has no `TypeKind::Infer`: remove its row"));
        } else if now < limit {
            wrong.push(format!(
                "`{file}` has {now} `TypeKind::Infer`, the row says {limit}: lower the row"
            ));
        }
    }
    wrong
}

/// GIVEN the count of `TypeKind::Infer` in each non-test file of `src/` outside `check/infer.rs`
/// and `check/infer/`
/// WHEN the files are counted with `syn`
/// THEN no file has more of them than its row says, and a file with fewer lowers its row
#[test]
fn infer_matches_should_not_grow() {
    const ALLOWED: &[(&str, usize)] = &[
        ("check/array.rs", 1),
        ("check/branch.rs", 1),
        ("check/cycle.rs", 1),
        ("check/expr.rs", 1),
        ("check/generic.rs", 21),
        ("check/join.rs", 4),
        ("check/join/join_report.rs", 2),
        ("check/operator.rs", 6),
        ("conformance.rs", 4),
        ("payload_limit.rs", 1),
        ("tir.rs", 2),
        ("types.rs", 4),
    ];
    let found = infer_matches();
    let wrong = check_infer_matches(&found, ALLOWED);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Whether `pat` names a `tir::TypeKind` variant (including through a local `TypeKind` alias),
/// ignoring `ast::TypeKind`.
fn pat_mentions_type_kind(pat: &syn::Pat, aliases: &[String]) -> bool {
    struct Finder<'a> {
        aliases: &'a [String],
        found: bool,
    }
    impl<'ast> Visit<'ast> for Finder<'_> {
        fn visit_path(&mut self, path: &'ast syn::Path) {
            if path.segments.len() >= 2
                && let Some(owner) = path.segments.iter().rev().nth(1)
            {
                let is_ast = path
                    .segments
                    .iter()
                    .rev()
                    .nth(2)
                    .is_some_and(|prev| prev.ident == "ast");
                let name = owner.ident.to_string();
                if !is_ast && (name == "TypeKind" || self.aliases.iter().any(|a| a == &name)) {
                    self.found = true;
                }
            }
            visit::visit_path(self, path);
        }
    }
    let mut finder = Finder {
        aliases,
        found: false,
    };
    finder.visit_pat(pat);
    finder.found
}

/// Whether `pat` is a catch-all wildcard (`_`, `other`, `..`, `(_, _)`, or an `|` holding one).
/// Guarded patterns (`syn::Pat::Guard`) are not wildcard arms and return `false`.
fn is_wildcard_pat(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::Wild(_) | syn::Pat::Rest(_) => true,
        syn::Pat::Ident(ident) => match &ident.subpat {
            Some((_, sub)) => is_wildcard_pat(sub),
            None => ident
                .ident
                .to_string()
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase() || c == '_'),
        },
        syn::Pat::Tuple(tuple) => {
            !tuple.elems.is_empty() && tuple.elems.iter().all(is_wildcard_pat)
        }
        syn::Pat::Paren(paren) => is_wildcard_pat(&paren.pat),
        syn::Pat::Reference(reference) => is_wildcard_pat(&reference.pat),
        syn::Pat::Or(or) => or.cases.iter().any(is_wildcard_pat),
        _ => false,
    }
}

/// Collects local `TypeKind` aliases from a `use` tree and flags `TypeKind::*` or direct variant
/// imports, ignoring `ast::TypeKind`.
fn collect_type_kind_aliases(
    tree: &syn::UseTree,
    under_ast: bool,
    under_type_kind: bool,
    aliases: &mut Vec<String>,
    infer_aliases: &mut Vec<String>,
    saw_unqualified: &mut bool,
) {
    match tree {
        syn::UseTree::Path(path) => {
            if under_type_kind {
                *saw_unqualified = true;
                return;
            }
            let next_ast = path.ident == "ast";
            let next_tk = !under_ast && path.ident == "TypeKind";
            collect_type_kind_aliases(
                &path.tree,
                next_ast,
                next_tk,
                aliases,
                infer_aliases,
                saw_unqualified,
            );
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                collect_type_kind_aliases(
                    item,
                    under_ast,
                    under_type_kind,
                    aliases,
                    infer_aliases,
                    saw_unqualified,
                );
            }
        }
        syn::UseTree::Rename(rename) => {
            if under_type_kind {
                if rename.ident == "self" {
                    aliases.push(rename.rename.to_string());
                } else {
                    if rename.ident == "Infer" {
                        infer_aliases.push(rename.rename.to_string());
                    }
                    *saw_unqualified = true;
                }
            } else if !under_ast && rename.ident == "TypeKind" {
                aliases.push(rename.rename.to_string());
            }
        }
        syn::UseTree::Name(name) => {
            if under_type_kind && name.ident != "self" {
                if name.ident == "Infer" {
                    infer_aliases.push("Infer".to_owned());
                }
                *saw_unqualified = true;
            }
        }
        syn::UseTree::Glob(_) => {
            if under_type_kind {
                infer_aliases.push("Infer".to_owned());
                *saw_unqualified = true;
            }
        }
    }
}

/// Whether `ty` names `tir::TypeKind` (or one of `aliases`), ignoring `ast::TypeKind`.
fn is_type_kind_type(ty: &syn::Type, aliases: &[String]) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    let Some(last) = path.path.segments.last() else {
        return false;
    };
    let is_ast = path
        .path
        .segments
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|prev| prev.ident == "ast");
    let name = last.ident.to_string();
    !is_ast && (name == "TypeKind" || aliases.iter().any(|a| a == &name))
}

fn path_name(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(path) => path_name(&path.path),
        _ => "_".to_owned(),
    }
}

#[derive(Default)]
struct TypeKindWildcards {
    aliases: Vec<String>,
    saw_unqualified: bool,
    mod_stack: Vec<String>,
    impl_stack: Vec<String>,
    fn_stack: Vec<String>,
    counts: BTreeMap<String, usize>,
}

impl TypeKindWildcards {
    fn scoped_prefix(&self) -> Option<String> {
        if let Some(parent) = self.fn_stack.last() {
            Some(parent.clone())
        } else if self.mod_stack.is_empty() {
            None
        } else {
            Some(self.mod_stack.join("::"))
        }
    }
}

impl<'ast> Visit<'ast> for TypeKindWildcards {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if !impl_item_attrs(item).is_some_and(is_test) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if !trait_item_attrs(item).is_some_and(is_test) {
            visit::visit_trait_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let saved = self.aliases.len();
        self.mod_stack.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
        self.mod_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let saved = self.aliases.len();
        let name = item.sig.ident.to_string();
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{name}"),
            None => name,
        };
        self.fn_stack.push(key);
        visit::visit_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let saved = self.aliases.len();
        let self_name = type_name(&item.self_ty);
        let owner = match &item.trait_ {
            Some((trait_path, _)) => format!("<{self_name} as {}>", path_name(trait_path)),
            None => self_name,
        };
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{owner}"),
            None => owner,
        };
        self.impl_stack.push(key);
        visit::visit_item_impl(self, item);
        self.impl_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let saved = self.aliases.len();
        let owner = self
            .impl_stack
            .last()
            .expect("an impl method should sit inside an impl");
        self.fn_stack.push(format!("{owner}::{}", item.sig.ident));
        visit::visit_impl_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        let saved = self.aliases.len();
        let name = item.ident.to_string();
        let key = match self.scoped_prefix() {
            Some(prefix) => format!("{prefix}::{name}"),
            None => name,
        };
        self.impl_stack.push(key);
        visit::visit_item_trait(self, item);
        self.impl_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        let saved = self.aliases.len();
        let owner = self
            .impl_stack
            .last()
            .expect("a trait method should sit inside a trait");
        self.fn_stack.push(format!("{owner}::{}", item.sig.ident));
        visit::visit_trait_item_fn(self, item);
        self.fn_stack.pop();
        self.aliases.truncate(saved);
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if is_type_kind_type(&item.ty, &self.aliases) {
            self.aliases.push(item.ident.to_string());
        }
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let saved = self.aliases.len();
        visit::visit_block(self, block);
        self.aliases.truncate(saved);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut ignored = Vec::new();
        collect_type_kind_aliases(
            &item.tree,
            false,
            false,
            &mut self.aliases,
            &mut ignored,
            &mut self.saw_unqualified,
        );
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        let matches_type_kind = expr
            .arms
            .iter()
            .any(|arm| pat_mentions_type_kind(&arm.pat, &self.aliases));
        if matches_type_kind {
            let n = expr
                .arms
                .iter()
                .filter(|arm| is_wildcard_pat(&arm.pat))
                .count();
            if n > 0 {
                let fn_key = self
                    .fn_stack
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "<top-level>".to_owned());
                *self.counts.entry(fn_key).or_insert(0) += n;
            }
        }
        visit::visit_expr_match(self, expr);
    }
}

/// Counts catch-all wildcard arms in `match` expressions over `TypeKind` per function in `file`,
/// and reports whether `file` imports `TypeKind` variants directly or via a glob.
fn count_type_kind_wildcards(file: &syn::File) -> (BTreeMap<String, usize>, bool) {
    let mut visitor = TypeKindWildcards::default();
    visitor.visit_file(file);
    (visitor.counts, visitor.saw_unqualified)
}

/// Wildcard arm counts in `match` expressions over `TypeKind` for each non-test function in
/// `src/check/`, keyed by `(file, fn)`.
fn type_kind_wildcards() -> (BTreeMap<(String, String), usize>, Vec<String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    let mut globs = Vec::new();
    for (file, parsed) in non_test_files(&root, &[root.join("check/mod.rs")]) {
        let (counts, saw_glob) = count_type_kind_wildcards(&parsed);
        if saw_glob {
            globs.push(file.clone());
        }
        for (fn_key, count) in counts {
            found.insert((file.clone(), fn_key), count);
        }
    }
    (found, globs)
}

fn check_type_kind_wildcards(
    found: &BTreeMap<(String, String), usize>,
    globs: &[String],
    allowed: &[(&str, &str, usize)],
) -> Vec<String> {
    let mut wrong = Vec::new();
    for file in globs {
        wrong.push(format!(
            "`{file}` imports `TypeKind::*`: import `TypeKind` instead so wildcard matches stay \
             checked"
        ));
    }
    let mut keys: Vec<(&str, &str)> = found
        .keys()
        .map(|(file, fn_key)| (file.as_str(), fn_key.as_str()))
        .collect();
    keys.extend(allowed.iter().map(|&(file, fn_key, _)| (file, fn_key)));
    keys.sort_unstable();
    keys.dedup();
    for (file, fn_key) in keys {
        let limit = allowed
            .iter()
            .find_map(|&(f, k, n)| (f == file && k == fn_key).then_some(n))
            .unwrap_or(0);
        let now = found
            .get(&(file.to_owned(), fn_key.to_owned()))
            .copied()
            .unwrap_or(0);
        if now > limit {
            wrong.push(format!(
                "`{file}` (`{fn_key}`) has {now} wildcard `TypeKind` match arm(s), the row says \
                 {limit}: list each `TypeKind` variant explicitly or use `check::infer::nominal` \
                 (CODING_STANDARDS.md)"
            ));
        } else if now == 0 {
            wrong.push(format!(
                "`{file}` (`{fn_key}`) has no wildcard `TypeKind` match arm: remove its row"
            ));
        } else if now < limit {
            wrong.push(format!(
                "`{file}` (`{fn_key}`) has {now} wildcard `TypeKind` match arm(s), the row says \
                 {limit}: lower the row"
            ));
        }
    }
    wrong
}

const ALLOWED_TYPE_KIND_WILDCARDS: &[(&str, &str, usize)] = &[
    ("check/alias.rs", "Checker::alias_path", 1),
    ("check/alias.rs", "Checker::make_check_with", 1),
    ("check/alias.rs", "ty_args", 1),
    ("check/any.rs", "Checker::any_misfit", 2),
    ("check/any.rs", "Checker::conversion_at", 1),
    ("check/any.rs", "Checker::converts_to_any", 1),
    ("check/any.rs", "Checker::make_any", 1),
    ("check/any.rs", "any_target", 1),
    ("check/any.rs", "mentions_self", 1),
    ("check/array.rs", "Checker::element", 1),
    ("check/array.rs", "expected_element", 1),
    ("check/array.rs", "optional_element", 1),
    ("check/assoc.rs", "Checker::closure_entries", 1),
    ("check/assoc.rs", "Checker::closure_len", 1),
    ("check/assoc.rs", "Checker::interfaces_for", 1),
    ("check/assoc.rs", "Checker::is_unknown", 1),
    ("check/assoc.rs", "Checker::member_type", 1),
    ("check/call.rs", "Checker::built_in_arity", 1),
    ("check/call.rs", "Checker::call_through", 1),
    ("check/call.rs", "Checker::idiom_of", 1),
    ("check/call.rs", "Checker::refuse_builtin", 1),
    ("check/call.rs", "Checker::reject_array_lacking", 1),
    ("check/call.rs", "Checker::unknown_call", 1),
    ("check/cycle.rs", "Checker::dbg_show", 1),
    ("check/cycle.rs", "Checker::growth", 1),
    ("check/cycle.rs", "Checker::shown_params_with", 1),
    ("check/cycle.rs", "Graph::args", 1),
    ("check/cycle.rs", "Graph::made", 1),
    ("check/cycle.rs", "Graph::types", 1),
    ("check/cycle.rs", "depths_and_assoc", 1),
    ("check/cycle.rs", "inline_of", 1),
    ("check/cycle.rs", "named", 1),
    ("check/enums.rs", "Buildable::node_of", 1),
    ("check/enums.rs", "Buildable::verdict", 1),
    ("check/enums.rs", "Checker::holds_of", 1),
    ("check/enums.rs", "Checker::holds_table", 1),
    ("check/enums.rs", "inline_enums::collect", 1),
    ("check/enums.rs", "names_itself::find", 1),
    ("check/exhaust.rs", "column", 1),
    ("check/expectation.rs", "Expectation::payload", 1),
    ("check/expr.rs", "open_any", 1),
    ("check/expr.rs", "takes_unit", 1),
    ("check/extend.rs", "Checker::extend_target", 1),
    ("check/extend.rs", "Checker::owner_args", 1),
    ("check/extend.rs", "holder_of", 1),
    ("check/extend.rs", "method_holder", 1),
    ("check/generic.rs", "Bindings::resolve_kind", 1),
    ("check/generic.rs", "Bindings::unknown_in", 1),
    ("check/generic.rs", "Checker::answered_by_several", 1),
    ("check/generic.rs", "Checker::assoc_open", 1),
    ("check/generic.rs", "Checker::blamed_part", 2),
    ("check/generic.rs", "Checker::generic_method", 2),
    ("check/generic.rs", "Checker::infer_call", 3),
    ("check/generic.rs", "Checker::lone_mismatch", 1),
    ("check/generic.rs", "Checker::meet_parts", 1),
    ("check/generic.rs", "Checker::method_args", 1),
    ("check/generic.rs", "Checker::path_method", 1),
    ("check/generic.rs", "Checker::required_join", 1),
    ("check/generic.rs", "Makes::of", 1),
    ("check/generic.rs", "fill_holes", 1),
    ("check/generic.rs", "inferred_origin", 1),
    ("check/generic.rs", "mark_by_assoc", 1),
    ("check/generic.rs", "names_marked_in", 1),
    ("check/generic.rs", "names_outside_in", 1),
    ("check/generic.rs", "params_named::walk", 1),
    ("check/generic.rs", "walk_parts", 1),
    ("check/infer.rs", "Table::conflict_pair", 1),
    ("check/infer.rs", "Table::find_mismatch_var_in", 7),
    ("check/infer.rs", "Table::find_occurs_var_in", 7),
    ("check/infer.rs", "Table::peel_array_raw", 1),
    ("check/infer.rs", "Table::peel_enum_raw", 1),
    ("check/infer.rs", "Table::peel_optional_raw", 1),
    ("check/infer.rs", "Table::unify_work_item", 1),
    ("check/infer.rs", "can_fill_clash", 2),
    ("check/interface.rs", "Checker::add_bound", 1),
    ("check/interface.rs", "Checker::bound", 1),
    ("check/interface.rs", "Checker::conforms", 1),
    ("check/interface.rs", "Checker::leaf", 1),
    ("check/interface.rs", "nesting", 1),
    ("check/join.rs", "Checker::conflict", 1),
    ("check/join.rs", "Checker::drop_opened", 1),
    ("check/join.rs", "Checker::enter", 3),
    ("check/join.rs", "fill_in", 1),
    ("check/join.rs", "hole_places", 1),
    ("check/join.rs", "leaf_fits", 1),
    ("check/join.rs", "leaf_part", 1),
    ("check/join.rs", "part_at", 1),
    ("check/join.rs", "part_in", 1),
    ("check/join/join_report.rs", "Checker::open_name", 1),
    ("check/member.rs", "Checker::call_writes", 1),
    ("check/member.rs", "Checker::field_is_array", 2),
    ("check/member.rs", "Checker::field_type", 1),
    ("check/member.rs", "Checker::find_field", 2),
    ("check/member.rs", "Checker::missing_method", 1),
    ("check/mod.rs", "Checker::never_constructed", 2),
    ("check/mod.rs", "Checker::owner_bounds", 1),
    ("check/mod.rs", "as_optional", 1),
    ("check/mod.rs", "payload", 1),
    ("check/operator.rs", "Checker::extra_layers", 1),
    ("check/optional.rs", "Checker::some_of", 1),
    ("check/optional.rs", "some_shape", 1),
    ("check/pattern.rs", "Checker::name_pattern", 1),
    ("check/pattern.rs", "Checker::variant_pattern", 1),
    ("check/pattern.rs", "literal_fits", 1),
    ("check/pattern.rs", "variant_inside", 1),
    ("check/place.rs", "Checker::chain_mut_self_call", 1),
    ("check/place.rs", "Checker::field_place", 1),
    ("check/place.rs", "Checker::optional_array_target", 1),
    ("check/place.rs", "Checker::place", 1),
    ("check/place.rs", "Checker::push", 1),
    ("check/place.rs", "Checker::receiver_writes", 1),
    ("check/place.rs", "Checker::replaceable", 2),
    ("check/place.rs", "Checker::struct_place", 1),
    ("check/place.rs", "Checker::struct_walk", 2),
    ("check/place.rs", "has_optional_layer", 1),
    ("check/range.rs", "Checker::cannot_slice", 1),
    ("check/range.rs", "Checker::range_write", 1),
    ("check/string.rs", "Checker::precision_help", 1),
    ("check/unused_names.rs", "Checker::record_shown_any", 1),
    ("check/unused_names.rs", "Checker::shown_types", 1),
];

/// GIVEN the count of catch-all wildcard arms in `match` expressions over `TypeKind` in each
/// non-test function of `src/check/`
/// WHEN the functions are counted again
/// THEN no file imports `TypeKind::*`, no function exceeds its row, and lower counts update it
#[test]
fn type_kind_wildcards_should_not_grow() {
    let (found, globs) = type_kind_wildcards();
    let wrong = check_type_kind_wildcards(&found, &globs, ALLOWED_TYPE_KIND_WILDCARDS);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const INFER_EDGE_PROBES: &[(&str, &str, usize)] = &[
    (
        "cfg(test) local statement",
        "fn f() { #[cfg(test)] let _ = TypeKind::Infer(InferId(0)); }",
        0,
    ),
    (
        "cfg(test) impl method",
        "impl X { #[cfg(test)] fn f(t: Type) -> bool { matches!(t.kind(), TypeKind::Infer(_)) } }",
        0,
    ),
    (
        "guarded write_back unreachable arm",
        r#"fn f(t: Type, ok: bool) -> bool {
            match t.kind() {
                TypeKind::Infer(_) if ok => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                _ => false,
            }
        }"#,
        1,
    ),
    (
        "bare write_back unreachable arm",
        r#"fn f(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => unreachable!("the checker's write_back should leave no inference variable"),
                _ => false,
            }
        }"#,
        0,
    ),
    (
        "semicolon block write_back unreachable arm",
        r#"fn f(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable");
                }
                _ => false,
            }
        }"#,
        0,
    ),
    (
        "TypeKind glob import",
        "fn f(k: TypeKind) -> bool { use crate::types::TypeKind::*; matches!(k, Infer(_)) }",
        1,
    ),
    (
        "TypeKind glob import ignores ast::TypeKind::Infer",
        "fn f(k: ast::TypeKind) -> bool { use crate::types::TypeKind::*; matches!(k, ast::TypeKind::Infer(_)) }",
        0,
    ),
    (
        "renamed Infer variant import",
        "fn f(k: TypeKind) -> bool { use crate::tir::TypeKind::Infer as I; matches!(k, I(_)) }",
        1,
    ),
    (
        "type alias to TypeKind",
        "fn f(k: TypeKind) -> bool { type AliasKind = TypeKind; matches!(k, AliasKind::Infer(_)) }",
        1,
    ),
    (
        "guarded matches! macro",
        "fn f(k: TypeKind, ok: bool) -> bool { matches!(k, TypeKind::Infer(_) if ok) }",
        1,
    ),
    (
        "vec! macro with TypeKind::Infer",
        "fn f(id: InferId) -> Vec<TypeKind> { vec![TypeKind::Infer(id); 2] }",
        1,
    ),
    (
        "block scope restores aliases",
        "fn a(k: TypeKind) -> bool { use crate::tir::TypeKind::Infer as I; type AK = TypeKind; matches!(k, I(_)) && matches!(k, AK::Infer(_)) }
         fn b(k: Other) -> bool { matches!(k, I(_)) || matches!(k, AK::Infer(_)) }",
        2,
    ),
    (
        "module scope restores aliases",
        "mod inner { use crate::tir::TypeKind::Infer as I; type AK = TypeKind; fn a(k: TypeKind) -> bool { matches!(k, I(_)) && matches!(k, AK::Infer(_)) } }
         fn outside(k: Other) -> bool { matches!(k, I(_)) || matches!(k, AK::Infer(_)) }",
        2,
    ),
];

/// GIVEN synthetic Rust code with `TypeKind::Infer` in comments, strings, tests, and real code
/// WHEN the infer guard counts `TypeKind::Infer` uses in the syntax tree
/// THEN it ignores comments, strings, `write_back` unreachable arms, and tests while counting
/// real AST uses
#[test]
fn infer_match_guard_should_ignore_comments_and_count_ast_matches() {
    const PROBE: &str = r#"
        // TypeKind::Infer(_) in a line comment should not count.
        /// TypeKind::Infer(_) in a doc comment should not count.
        const LABEL: &str = "types::TypeKind::Infer";
        fn in_match(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => true,
                _ => false,
            }
        }
        fn in_matches_macro(t: Type) -> bool {
            matches!(t.kind(), TypeKind::Optional(_) | TypeKind::Infer(_))
        }
        fn in_nested_macro(t: Type) {
            assert!(matches!(t.kind(), TypeKind::Infer(_)));
        }
        fn in_if_let(t: Type) -> bool {
            if let TypeKind::Infer(_) = t.kind() { true } else { false }
        }
        fn in_expr() -> TypeKind {
            TypeKind::Infer(InferId(0))
        }
        fn in_alias(t: Type) -> bool {
            use crate::tir::TypeKind as TK;
            matches!(t.kind(), TK::Infer(_))
        }
        fn write_back_unreachable(t: Type) -> bool {
            match t.kind() {
                TypeKind::Infer(_) => {
                    unreachable!("the checker's write_back should leave no inference variable")
                }
                _ => false,
            }
        }
        fn ast_kind(t: ast::Type) -> bool {
            matches!(t.kind, ast::TypeKind::Infer(_))
        }
        #[cfg(test)]
        mod tests {
            fn ignored(t: Type) -> bool {
                matches!(t.kind(), TypeKind::Infer(_))
            }
        }
    "#;
    let probe = syn::parse_file(PROBE).expect("the infer probe should parse");
    assert_eq!(
        count_infer_matches(&probe),
        6,
        "only real AST TypeKind::Infer uses outside comments, strings, unreachable, ast, and tests should count"
    );

    let mut found = BTreeMap::new();
    found.insert("check/example.rs".to_owned(), 2);
    let errors = check_infer_matches(&found, &[("check/example.rs", 1)]);
    assert_eq!(errors.len(), 1, "expected one ratchet failure");
    assert!(
        errors[0].contains("check::infer::nominal"),
        "failure message should mention check::infer::nominal: {}",
        errors[0]
    );

    for &(label, src, want) in INFER_EDGE_PROBES {
        let parsed = syn::parse_file(src).unwrap_or_else(|e| panic!("{label} should parse: {e}"));
        assert_eq!(count_infer_matches(&parsed), want, "{label}");
    }
}

/// GIVEN synthetic `match` expressions over `TypeKind` and other enums
/// WHEN the wildcard guard counts catch-all arms
/// THEN it counts `_`, `(..)`, `(_, _)`, bindings, and `TypeKind` aliases per function. It
/// rejects direct `TypeKind` variant or glob imports, and ignores guards, one-sided pairs,
/// `ast::TypeKind`, other enums, and tests.
#[test]
fn type_kind_wildcard_guard_should_count_only_catch_all_arms() {
    const PROBE: &str = "\
        fn wild(t: Type) -> bool { match t.kind() { TypeKind::Array(_) => true, _ => false } }
        fn pair_wild(a: Type, b: Type) -> bool {
            match (a.kind(), b.kind()) {
                (TypeKind::Array(_), TypeKind::Array(_)) => true,
                (TypeKind::Optional(_), _) => true,
                (_, _) => false,
            }
        }
        fn rest_wild(a: Type, b: Type) -> bool {
            match (a.kind(), b.kind()) {
                (TypeKind::I64, TypeKind::I64) => true,
                (..) => false,
            }
        }
        fn binding_wild(t: Type) -> bool {
            match t.kind() { TypeKind::I64 => true, other => false }
        }
        fn guarded(t: Type, ok: bool) -> bool {
            match t.kind() { TypeKind::I64 => true, _ if ok => true, TypeKind::Bool => false }
        }
        fn aliased_use(t: Type) -> bool {
            use crate::tir::TypeKind as TK;
            match t.kind() { TK::I64 => true, _ => false }
        }
        fn aliased_group(t: Type) -> bool {
            use crate::tir::TypeKind::{self as GK};
            match t.kind() { GK::I64 => true, _ => false }
        }
        fn aliased_type(t: Type) -> bool {
            type AliasKind = TypeKind;
            match t.kind() { AliasKind::I64 => true, _ => false }
        }
        fn ast_kind(t: ast::Type) -> bool {
            match t.kind { ast::TypeKind::Name(_) => true, _ => false }
        }
        fn other_enum(x: Option<i64>) -> bool { match x { Some(_) => true, _ => false } }
        impl Checker {
            #[cfg(test)]
            fn test_method(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        #[cfg(test)]
        impl Checker {
            fn in_test_impl(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        #[cfg(test)]
        mod tests {
            fn ignored(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }";
    let probe = syn::parse_file(PROBE).expect("the wildcard probe should parse");
    let want: BTreeMap<String, usize> = [
        ("aliased_group", 1),
        ("aliased_type", 1),
        ("aliased_use", 1),
        ("binding_wild", 1),
        ("pair_wild", 1),
        ("rest_wild", 1),
        ("wild", 1),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    assert_eq!(
        count_type_kind_wildcards(&probe),
        (want, false),
        "only wild, pair_wild, rest_wild, binding_wild, and the three alias forms should count"
    );

    for (label, src) in [
        (
            "bare glob",
            "use crate::tir::TypeKind::*;
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
        (
            "grouped glob",
            "use crate::tir::TypeKind::{*};
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
        (
            "direct variant import",
            "use crate::tir::TypeKind::{I64};
             fn f(t: Type) -> bool { match t.kind() { I64 => true, _ => false } }",
        ),
    ] {
        let parsed = syn::parse_file(src).expect("the import probe should parse");
        assert_eq!(
            count_type_kind_wildcards(&parsed),
            (BTreeMap::new(), true),
            "{label} should be flagged"
        );
    }
}

/// GIVEN free functions, inherent impls, a trait impl, a trait default method, and a submodule
/// WHEN a wildcard moves from `alpha` to `beta` while the other keys keep their rows
/// THEN the ratchet flags `alpha` as removed and `beta` with the `check::infer::nominal` hint
#[test]
fn type_kind_wildcard_guard_should_key_by_file_and_function() {
    const PROBE: &str = "\
        fn alpha(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, TypeKind::Bool => false } }
        fn beta(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        impl First {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Second {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        impl Trait for First {
            fn check(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        trait Helper {
            fn help(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
        mod inner {
            fn helper(t: Type) -> bool { match t.kind() { TypeKind::I64 => true, _ => false } }
        }
    ";
    let probe = syn::parse_file(PROBE).expect("the per-function probe should parse");
    let (counts, saw_glob) = count_type_kind_wildcards(&probe);
    assert!(!saw_glob, "probe should not trigger glob check");
    let found: BTreeMap<(String, String), usize> = counts
        .into_iter()
        .map(|(fn_key, n)| (("check/sample.rs".to_owned(), fn_key), n))
        .collect();
    let allowed = [
        ("check/sample.rs", "<First as Trait>::check", 1),
        ("check/sample.rs", "First::check", 1),
        ("check/sample.rs", "Helper::help", 1),
        ("check/sample.rs", "Second::check", 1),
        ("check/sample.rs", "alpha", 1),
        ("check/sample.rs", "inner::helper", 1),
    ];
    let errors = check_type_kind_wildcards(&found, &[], &allowed);
    assert_eq!(
        errors.len(),
        2,
        "moving one wildcard from alpha to beta should fail both entries: {errors:?}"
    );
    assert!(
        errors[0].contains("`alpha`") && errors[0].contains("remove its row"),
        "first error should flag removed wildcard in alpha: {}",
        errors[0]
    );
    assert!(
        errors[1].contains("`beta`") && errors[1].contains("check::infer::nominal"),
        "second error should flag new wildcard in beta with nominal hint: {}",
        errors[1]
    );
}
