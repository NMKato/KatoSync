// Created by NMKato Solutions. Disposable Windows fixtures for node:test only.
// Node's mode bits do not describe an NTFS DACL. Use a fixed, local .NET ACL
// probe only for roots allocated here. No notice data enters the process.
import {execFileSync} from "node:child_process";
import {randomUUID} from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const roots=new Set();
const probe=String.raw`
$ErrorActionPreference='Stop'
$root=$env:QA_JOURNAL
$marker=[IO.Path]::Combine($root,'rc66l-device-revoked.lock')
$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User
if ($env:QA_OP -eq 'create') {
  $acl=[Security.AccessControl.DirectorySecurity]::new()
  $acl.SetAccessRuleProtection($true,$false)
  $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
  [void][IO.Directory]::CreateDirectory($root,$acl)
}
if ([IO.File]::GetAttributes($root) -band [IO.FileAttributes]::ReparsePoint) { throw 'not a directory' }
if ($env:QA_OP -eq 'expose-empty-root') {
  if ([IO.Directory]::GetFileSystemEntries($root).Length) { throw 'not empty' }
  $acl=[IO.Directory]::GetAccessControl($root)
  $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new([Security.Principal.SecurityIdentifier]::new('S-1-1-0'),'Read','Allow'))
  [IO.Directory]::SetAccessControl($root,$acl)
  return
}
function Test-PrivateAcl($acl,$directory) {
  $type=[Security.Principal.SecurityIdentifier]
  $rules=$acl.GetAccessRules($true,$true,$type)
  $r=$rules[0]
  if (($acl.GetOwner($type) -ne $sid) -or ($rules.Count -ne 1) -or
      ($r.IdentityReference -ne $sid) -or ($r.AccessControlType -ne 'Allow') -or
      ($r.FileSystemRights -ne 'FullControl') -or ($r.PropagationFlags -ne 'None') -or
      ($directory -and (!$acl.AreAccessRulesProtected -or [int]$r.InheritanceFlags -ne 3))) {
    throw 'non-private journal'
  }
}
Test-PrivateAcl ([IO.Directory]::GetAccessControl($root)) $true
if ($env:QA_OP -eq 'marker') {
  Test-PrivateAcl ([IO.File]::GetAccessControl($marker)) $false
}
'private'
`;
function check(dir,op){
  if(process.platform!=="win32"||!process.env.NODE_TEST_CONTEXT||!roots.has(dir))
    throw Error("unregistered QA root");
  const {SystemRoot}=process.env;
  const exe=path.join(SystemRoot,"System32","WindowsPowerShell","v1.0","powershell.exe");
  if(!/^[A-Za-z]:\\Windows\\System32\\WindowsPowerShell\\v1\.0\\powershell\.exe$/i.test(exe))
    throw Error("unexpected system path");
  return execFileSync(exe,["-NoLogo","-NoProfile","-NonInteractive","-Command",probe],{
    shell:false,windowsHide:true,timeout:10000,encoding:"utf8",stdio:["ignore","pipe","pipe"],
    env:{SystemRoot,windir:SystemRoot,QA_OP:op,QA_JOURNAL:dir}
  }).trim();
}
export function createWindowsRoot(){
  const dir=path.join(fs.realpathSync(os.tmpdir()),"katosync-stage4al-"+randomUUID());
  roots.add(dir);
  if(check(dir,"create")!=="private")throw Error("insecure QA directory");
  return dir;
}
export function assertWindowsPrivate(dir,marker=false){
  if(check(dir,marker?"marker":"root")!=="private")throw Error("insecure QA journal");
}
export function exposeEmptyWindowsRoot(dir){check(dir,"expose-empty-root");}
export function forgetWindowsRoot(dir){roots.delete(dir);}
