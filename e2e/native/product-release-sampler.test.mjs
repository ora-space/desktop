import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { fileURLToPath } from "node:url";

test("Windows listener guard accepts only loopback endpoints owned by the target tree",
  { skip: process.platform !== "win32" }, () => {
    const sampler = fileURLToPath(new URL("./product-release-sampler.ps1", import.meta.url));
    const encoded = Buffer.from(`
      $ErrorActionPreference = 'Stop'
      $ast = [System.Management.Automation.Language.Parser]::ParseFile(
          '${sampler.replaceAll("'", "''")}', [ref]$null, [ref]$null
      )
      $guard = $ast.Find({ param($node)
          $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
              $node.Name -eq 'Test-WebViewDebugListeners'
      }, $false)
      . ([scriptblock]::Create($guard.Extent.Text))
      $ipv4 = '  TCP  127.0.0.1:9229  0.0.0.0:0  LISTENING  12'
      $ipv6 = '  TCP  [::1]:9229  [::]:0  LOCALIZED  13'
      $active = '  TCP  127.0.0.1:9229  127.0.0.1:5102  ESTABLISHED  99'
      $wrongPort = '  TCP  0.0.0.0:19229  0.0.0.0:0  LISTENING  99'
      $public = '  TCP  0.0.0.0:9229  0.0.0.0:0  LISTENING  12'
      $foreign = '  TCP  [::1]:9229  [::]:0  LISTENING  99'
      if (!(Test-WebViewDebugListeners @($ipv4, $ipv6, $active, $wrongPort) 9229 @(12, 13))) {
          throw 'Rejected target loopback listeners'
      }
      foreach ($rows in @(@($ipv4, $public), @($ipv6, $foreign), @($active, $wrongPort))) {
          if (Test-WebViewDebugListeners $rows 9229 @(12, 13)) { throw 'Accepted an invalid listener set' }
      }
    `, "utf16le").toString("base64");
    const result = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand", encoded],
      { encoding: "utf8", timeout: 15_000, windowsHide: true });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr || result.stdout);
  });
