//! Structured Pipelines v2: `decode`, `derive`, streaming `emit`, virtual `sink`s, and typed TSV.

mod common;

use common::{oslo_bin, run_in};
use std::os::unix::fs::PermissionsExt;

fn run_lua_script(dir: &std::path::Path, script: &str) -> (i32, String, String) {
    let path = dir.join("test.lua");
    std::fs::write(&path, script).unwrap();
    let r = run_in(
        dir,
        &format!("{} --norc {}", oslo_bin().display(), path.display()),
    );
    (r.status, r.out().to_string(), r.stderr)
}

#[test]
fn decode_claims_external_only_into_structured_verbs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake_ss = dir.path().join("fake_ss");
    std::fs::write(
        &fake_ss,
        "#!/bin/sh\nprintf 'tcp ESTAB 127.0.0.1:8080\\ntcp LISTEN 0.0.0.0:22\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ss, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (status, out, err) = run_lua_script(
        dir.path(),
        &format!(
            r#"
local cmd = "{fake}"
oslo.register_parser {{
  name = "fake_ss",
  claims = function(argv) return argv[1] == cmd end,
  columns = {{ "proto", "state", "peer" }},
  parse = function(text)
    local out = {{}}
    for line in text:gmatch("[^\n]+") do
      local p, s, peer = line:match("(%S+)%s+(%S+)%s+(%S+)")
      if p then out[#out + 1] = {{ proto = p, state = s, peer = peer }} end
    end
    return out
  end,
}}
print("parsers=" .. table.concat(oslo.parsers(), ","))
local bare = oslo.proc.capture(cmd .. " -tan")
print("bare_lines=" .. select(2, bare.out:gsub("\n", "")) + 1)
local byte_pipe = oslo.proc.capture(cmd .. " -tan | grep LISTEN")
print("grep=" .. byte_pipe.out)
local raw_lines = oslo.proc.capture(cmd .. " -tan | lines | length")
print("lines=" .. raw_lines.out)
local decoded = oslo.proc.capture(cmd .. " -tan | where 'state == \"ESTAB\"' | cols proto peer")
print("decoded=" .. decoded.out)
local bad = oslo.proc.capture(cmd .. " -tan | cols nope 2>/dev/null")
print("bad_status=" .. bad.status)
"#,
            fake = fake_ss.display()
        ),
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        out,
        "parsers=fake_ss\nbare_lines=2\ngrep=tcp LISTEN 0.0.0.0:22\nlines=2\ndecoded=tcp\t127.0.0.1:8080\nbad_status=2"
    );
}

#[test]
fn derive_adds_computed_columns_for_filtering_and_plan_checks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (status, out, err) = run_lua_script(
        dir.path(),
        r#"
oslo.register_tool {
  name = "items",
  produces = "rows",
  columns = { "name", "bytes" },
  rows = function()
    return {
      { name = "small", bytes = 512 },
      { name = "big", bytes = 4096 },
    }
  end,
}
oslo.rows.derive {
  tool = "items",
  columns = {
    kb = function(r) return r.bytes / 1024 end,
  },
  show = { "name", "kb" },
}
local filtered = oslo.proc.capture("items | where 'kb >= 4' | cols name kb")
print("filtered=" .. filtered.out)
local full = oslo.proc.capture("items | cols name bytes kb | length")
print("full=" .. full.out)
local typo = oslo.proc.capture("items | cols missing_col 2>/dev/null")
print("typo=" .. typo.status)
"#,
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(out, "filtered=big\t4\nfull=2\ntypo=2");
}

#[test]
fn emit_streams_and_cancels_producer_early() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (status, out, err) = run_lua_script(
        dir.path(),
        r#"
produced = 0
oslo.register_tool {
  name = "ticks",
  produces = "rows",
  columns = { "n" },
  emit = function(argv, input, yield)
    for i = 1, 100000 do
      produced = i
      if not yield({ n = i }) then
        break
      end
    end
  end,
}
local s = oslo.proc.exec("ticks | where 'n % 2 == 0' | first 3")
print("status=" .. s .. ",produced=" .. produced)

produced = 0
local f = oslo.proc.exec("ticks | first 5 | length")
print("folded_status=" .. f .. ",produced=" .. produced)
"#,
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        out,
        "2\n4\n6\nstatus=0,produced=6\n5\nfolded_status=0,produced=5"
    );
}

#[test]
fn emit_also_materializes_for_blocking_verbs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (status, out, err) = run_lua_script(
        dir.path(),
        r#"
oslo.register_tool {
  name = "three",
  produces = "rows",
  columns = { "n" },
  emit = function(argv, input, yield)
    for i = 1, 3 do
      if not yield({ n = i }) then break end
    end
  end,
}
local r = oslo.proc.capture("three | sort-by -r n")
local joined = r.out:gsub("\n", ",")
print(joined)
"#,
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(out, "3,2,1");
}

#[test]
fn virtual_sinks_deliver_rows_and_text_and_respect_posix_and_real_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real_file = dir.path().join("existing.txt");
    std::fs::write(&real_file, "initial").unwrap();

    let (status, out, err) = run_lua_script(
        dir.path(),
        &format!(
            r#"
oslo.register_tool {{
  name = "nums",
  produces = "rows",
  columns = {{ "n", "label" }},
  rows = function()
    return {{ {{ n = 1, label = "one" }}, {{ n = 2, label = "two" }}, {{ n = 3, label = "three" }} }}
  end,
}}

local void_r = oslo.proc.capture("nums | where 'n > 1' > /dev/void")
print("void=" .. void_r.status .. ":" .. #void_r.out)

local rows_status = oslo.proc.exec("nums | where 'n >= 2' > /dev/rows:big")
local saved = oslo.rows.var("big")
print("rows_var=" .. rows_status .. ":" .. #saved .. ":" .. saved[1].n .. ":" .. saved[2].label)
print("var_names=" .. table.concat(oslo.rows.vars(), ","))

local seen_target, seen_count, seen_text = "", -1, ""
oslo.register_sink {{
  prefix = "/dev/custom:",
  write = function(target, rows, text)
    seen_target = target
    seen_count = rows and #rows or -1
    seen_text = text
  end,
}}
print("sinks=" .. table.concat(oslo.sinks(), ","))
oslo.proc.exec("nums | first 2 > /dev/custom:rows")
print("custom_rows=" .. seen_target .. ":" .. seen_count)

oslo.proc.exec("nums | first 1 | to json > /dev/custom:json")
print("custom_json=" .. seen_target .. ":" .. seen_count .. ":" .. tostring(seen_text:find('"label": "one"') ~= nil))

-- Existing real file on disk wins over a matching sink prefix.
local hit_real_sink = false
oslo.register_sink {{
  prefix = "{real}",
  write = function() hit_real_sink = true end,
}}
oslo.proc.exec("nums | first 1 > {real}")
print("real_sink_hit=" .. tostring(hit_real_sink))

-- POSIX mode disables virtual sinks.
local ok_posix = pcall(oslo.proc.exec, "set -o posix; nums | first 1 > /dev/rows:nope 2>/dev/null")
print("posix_failed=" .. tostring(not ok_posix) .. ",has_nope=" .. tostring(oslo.rows.var("nope") ~= nil))
"#,
            real = real_file.display()
        ),
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        out,
        "void=0:0\nrows_var=0:2:2:three\nvar_names=big\nsinks=/dev/custom:\ncustom_rows=/dev/custom:rows:2\ncustom_json=/dev/custom:json:-1:true\nreal_sink_hit=false\nposix_failed=true,has_nope=false"
    );
}

#[test]
fn typed_tsv_roundtrips_types_and_escapes_in_pipeline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (status, out, err) = run_lua_script(
        dir.path(),
        r#"
oslo.register_tool {
  name = "typed_demo",
  produces = "rows",
  rows = function()
    return {
      { id = "007", count = 42, ok = true, sz = oslo.rows.size(2048), note = "a\tb\nc" },
      { id = "008", count = 7, ok = false, sz = oslo.rows.size(512), note = "plain" },
    }
  end,
}
local raw = oslo.proc.capture("typed_demo | to tsv --typed")
print("has_header=" .. tostring(raw.out:find("!type\tstr\tint\tbool\tsize\tstr", 1, true) ~= nil))

oslo.proc.exec("typed_demo | to tsv --typed | from tsv > /dev/rows:back")
local back = oslo.rows.var("back")
print("id_type=" .. type(back[1].id) .. ":" .. back[1].id)
print("count=" .. type(back[1].count) .. ":" .. back[1].count)
print("ok=" .. type(back[1].ok) .. ":" .. tostring(back[1].ok))
print("sz=" .. back[1].sz)
print("note_ok=" .. tostring(back[1].note == "a\tb\nc"))
"#,
    );
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        out,
        "has_header=true\nid_type=string:007\ncount=number:42\nok=boolean:true\nsz=2048\nnote_ok=true"
    );
}
