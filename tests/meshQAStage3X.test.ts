import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
const r=path=>readFileSync(new URL("../"+path,import.meta.url),"utf8");
const cfg=JSON.parse(r("src-tauri/tauri.mesh-qa-stage3x.conf.json"));
const build=r("scripts/build-mesh-qa-stage3x-macos.sh");
test("Stage3X has a distinct native bundle identifier and visible QA title",()=>{
 assert.equal(cfg.identifier,"com.nmkato.katosync.meshqa.stage3x");
 assert.notEqual(cfg.identifier,"com.nmkato.katosync.meshqa");
 assert.match(cfg.app.windows[0].title,/Stage3X/);
});
test("Stage3X signed QA installer never overwrites earlier apps",()=>{
 assert.match(build,/! -e "\$OUT"/);
 assert.match(build,/STAGE3X_UNEXPECTED_OUTPUT_PATH/);
 assert.match(build,/KatoSync Mesh QA Stage2I\.app/);
 assert.match(build,/KatoSync Mesh QA Stage3X\.app/);
 assert.match(build,/codesign --verify --deep --strict "\$BASE"/);
 assert.match(build,/codesign --verify --deep --strict "\$OUT"/);
 assert.match(build,/PlistBuddy.*CFBundleIdentifier/);
 assert.match(build,/--features stage3x-qa/);
 assert.match(build,/VITE_KATOOS_AUTH_QA=1 npm run build/);
});
