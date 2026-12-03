//! Custom Lua glob qualifiers registered via `oslo.register_qualifier`.

mod common;

use common::{oslo_bin, run_in};

fn run_lua_in_fixture(script: &str) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("alpha.log"), "hello").unwrap();
    std::fs::write(dir.path().join("beta.log"), "world!").unwrap();
    std::fs::write(dir.path().join("empty.log"), "").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "todo").unwrap();
    std::fs::write(dir.path().join("probe.lua"), script).unwrap();
    let r = run_in(
        dir.path(),
        &format!("{} --norc probe.lua", oslo_bin().display()),
    );
    assert_eq!(r.status, 0, "{script}\n{}", r.stderr);
    r.out().to_string()
}

#[test]
fn custom_boolean_qualifier_works_in_lua_and_glob_builtin() {
    let out = run_lua_in_fixture(
        r#"
oslo.register_qualifier("nonempty", function(e)
  return e.size > 0
end)
print("lua=" .. table.concat(oslo.glob("*.log", { nonempty = true }), ","))
print("names=" .. table.concat(oslo.qualifiers(), ","))
local r = oslo.proc.capture("glob --nonempty '*.log'")
print("sh=" .. r.out:gsub("\n", ","))
"#,
    );
    assert_eq!(
        out,
        "lua=alpha.log,beta.log\nnames=nonempty\nsh=alpha.log,beta.log"
    );
}

#[test]
fn custom_valued_qualifier_works_across_frontends() {
    let out = run_lua_in_fixture(
        r#"
oslo.register_qualifier {
  name = "starts",
  takes_value = true,
  test = function(e, prefix)
    return e.name:sub(1, #prefix) == prefix
  end,
}
print("lua=" .. table.concat(oslo.glob("*.log", { starts = "be" }), ","))
local r = oslo.proc.capture("glob --starts al '*.log'")
print("sh=" .. r.out)
"#,
    );
    assert_eq!(out, "lua=beta.log\nsh=alpha.log");
}

#[test]
fn prompt_rewriter_recognizes_registered_custom_qualifier() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.log");
    let b = dir.path().join("bb.log");
    std::fs::write(&a, "1").unwrap();
    std::fs::write(&b, "22").unwrap();

    oslo_base::glob::qualify::custom::clear();
    oslo_base::glob::qualify::custom::register(
        "longname",
        false,
        std::rc::Rc::new(|entry, _| entry.name().len() >= 6),
    );
    assert!(oslo_base::glob::qualify::is_name("longname"));

    let line = format!("echo {}/*.log(longname)", dir.path().display());
    let rewritten = oslo_ui::completion::qualified::rewrite(&line)
        .expect("rewrite succeeds")
        .expect("qualified glob found");
    assert!(rewritten.contains("bb.log"), "{rewritten}");
    assert!(!rewritten.contains("a.log"), "{rewritten}");

    oslo_base::glob::qualify::custom::clear();
}
