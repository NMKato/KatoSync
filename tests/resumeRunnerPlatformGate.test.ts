import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
const native=readFileSync(new URL("../src-tauri/src/lib.rs",import.meta.url),"utf8")
 .replaceAll(String.fromCharCode(13),"");

test("macOS Terminal resume has safe non-macOS fallback",()=>{
 // Match the cfg attached to each command. Browser launch and window handling
 // have unrelated platform guards earlier in the file.
 const implementations=[...native.matchAll(/^#\[cfg\(([^\n]+)\)\]\n(?:\/\/\/[^\n]*\n)*#\[tauri::command\]\nfn resume_runner_session\([\s\S]*?^}/gm)];
 assert.equal(implementations.length,2);
 const mac=implementations.find(([,cfg])=>cfg==='target_os = "macos"');
 const fallback=implementations.find(([,cfg])=>cfg==='not(target_os = "macos")');
 assert.ok(mac);
 assert.ok(fallback);
 assert.doesNotMatch(mac[0],/RESUME_UNSUPPORTED_PLATFORM/);
 assert.match(fallback[0],/Err\("RESUME_UNSUPPORTED_PLATFORM"\.to_string\(\)\)/);
 assert.doesNotMatch(fallback[0],/Command::new|\.spawn\(/);
});
