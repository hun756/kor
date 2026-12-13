import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;

async function startClient(): Promise<void> {
  const config = vscode.workspace.getConfiguration("kor");
  const serverPath = config.get<string>("lsp.path", "kor1");
  const userArgs = config.get<string[]>("lsp.args", []);
  const serverOptions: ServerOptions = {
    command: serverPath,
    args: [...userArgs, "lsp"],
    transport: TransportKind.stdio,
  };
  const trace = config.get<string>("trace.server", "off");
  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "kor" }],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher("**/*.kr"),
    },
    traceOutputChannel: trace === "off" ? undefined : vscode.window.createOutputChannel("KOR LSP trace"),
  };
  client = new LanguageClient("kor", "KOR Language Server", serverOptions, clientOptions);
  await client.start();
}

export async function activate(_context: vscode.ExtensionContext): Promise<void> {
  const restart = vscode.commands.registerCommand("kor.restartLanguageServer", async () => {
    if (client) {
      await client.stop();
      client = undefined;
    }
    await startClient();
    void vscode.window.showInformationMessage("KOR language server restarted.");
  });
  _context.subscriptions.push(restart);
  await startClient();
}

export async function deactivate(): Promise<void> {
  if (client) {
    await client.stop();
    client = undefined;
  }
}
