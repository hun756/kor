import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  Trace,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;
let outputChannel: vscode.OutputChannel | undefined;
let statusBar: vscode.StatusBarItem | undefined;
let restartQueue: Promise<void> = Promise.resolve();

type ServerState = "stopped" | "starting" | "running" | "error";

function setStatus(state: ServerState, detail?: string): void {
  if (!statusBar) {
    return;
  }
  switch (state) {
    case "starting":
      statusBar.text = "$(sync~spin) KOR LSP";
      statusBar.tooltip = "KOR language server is starting";
      break;
    case "running":
      statusBar.text = "$(check) KOR LSP";
      statusBar.tooltip = detail ? `KOR language server running (${detail})` : "KOR language server running";
      break;
    case "error":
      statusBar.text = "$(error) KOR LSP";
      statusBar.tooltip = detail ? `KOR language server error: ${detail}` : "KOR language server error";
      break;
    default:
      statusBar.text = "$(circle-slash) KOR LSP";
      statusBar.tooltip = "KOR language server stopped";
      break;
  }
  statusBar.show();
}

function traceLevel(name: string): Trace {
  switch (name) {
    case "messages":
      return Trace.Messages;
    case "verbose":
      return Trace.Verbose;
    default:
      return Trace.Off;
  }
}

function serverConfig(): { command: string; args: string[]; trace: string } {
  const config = vscode.workspace.getConfiguration("kor");
  const command = config.get<string>("server.path", "kor");
  const args = config.get<string[]>("server.args", ["lsp"]);
  const trace = config.get<string>("trace.server", "off");
  return {
    command: command.trim().length > 0 ? command : "kor",
    args: Array.isArray(args) ? args.filter((arg) => typeof arg === "string") : ["lsp"],
    trace,
  };
}

async function stopClient(): Promise<void> {
  const active = client;
  client = undefined;
  if (!active) {
    return;
  }
  try {
    await active.stop();
  } catch {
    // The server may already have exited (e.g. after a failed start).
  }
}

async function startClient(): Promise<void> {
  const { command, args, trace } = serverConfig();
  setStatus("starting");
  const serverOptions: ServerOptions = {
    command,
    args: [...args],
    transport: TransportKind.stdio,
  };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: "file", language: "kor" }],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher("**/*.kr"),
    },
    diagnosticCollectionName: "kor",
    traceOutputChannel: outputChannel,
  };
  const next = new LanguageClient("kor", "KOR Language Server", serverOptions, clientOptions);
  client = next;
  try {
    await next.start();
    await next.setTrace(traceLevel(trace));
    if (client === next) {
      setStatus("running", `${command} ${args.join(" ")}`.trim());
    }
  } catch (error) {
    if (client === next) {
      client = undefined;
    }
    const message = error instanceof Error ? error.message : String(error);
    setStatus("error", message);
    void vscode.window.showErrorMessage(
      `KOR language server failed to start (${command} ${args.join(" ")}): ${message}`,
    );
  }
}

function restartClient(): Promise<void> {
  restartQueue = restartQueue
    .catch(() => undefined)
    .then(async () => {
      setStatus("starting");
      await stopClient();
      await startClient();
    });
  return restartQueue;
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  outputChannel = vscode.window.createOutputChannel("KOR LSP");
  statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 20);
  statusBar.command = "kor.restartServer";
  setStatus("stopped");

  context.subscriptions.push(
    outputChannel,
    statusBar,
    vscode.commands.registerCommand("kor.restartServer", async () => {
      await restartClient();
      void vscode.window.showInformationMessage("KOR language server restarted.");
    }),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration("kor.server")) {
        void restartClient();
        return;
      }
      if (event.affectsConfiguration("kor.trace.server") && client) {
        const { trace } = serverConfig();
        void client.setTrace(traceLevel(trace));
      }
    }),
  );

  await restartClient();
}

export async function deactivate(): Promise<void> {
  await restartQueue.catch(() => undefined);
  await stopClient();
  setStatus("stopped");
}
