import SwiftUI

struct CommandsView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var commandsPlugin: CommandsPlugin

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            if let result = commandsPlugin.lastResult {
                resultBar(result)
            }

            if !commandsPlugin.isAvailable {
                emptyState("Connect to a desktop to run remote commands.")
            } else if commandsPlugin.commands.isEmpty {
                emptyState("No commands are configured on the desktop.")
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(commandsPlugin.commands) { command in
                            commandRow(command)
                        }
                    }
                    .padding(.horizontal, isRegular ? 24 : 16)
                    .padding(.vertical, 8)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
    }

    private func commandRow(_ command: RemoteCommandDefinition) -> some View {
        let p = themeStore.palette
        return HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(command.name.isEmpty ? command.id : command.name)
                        .font(.system(size: 13.5, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                        .lineLimit(1)

                    if command.detached {
                        Text("detached")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.textFaint)
                    }
                }

                if !command.description.isEmpty {
                    Text(command.description)
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(p.textFaint)
                        .lineLimit(2)
                }
            }

            Spacer(minLength: 10)

            AnchorSecondaryButton(title: "Run", systemImage: "play.fill") {
                commandsPlugin.run(command)
            }
        }
        .padding(.vertical, 12)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }

    private func resultBar(_ result: RemoteCommandResult) -> some View {
        let p = themeStore.palette
        let accentBorder: Color = {
            switch result.status {
            case .started: return p.accent
            case .done: return p.connected
            case .failed: return p.danger
            }
        }()

        return HStack(spacing: 10) {
            Text(resultText(result))
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(result.status == .failed ? p.danger : p.textPrimary)
                .lineLimit(2)
            Spacer()
            if result.status == .started && !result.executionID.isEmpty {
                AnchorSecondaryButton(title: "Stop", destructive: true) {
                    commandsPlugin.killCurrent()
                }
            } else {
                Button {
                    commandsPlugin.clearResult()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(p.textFaint)
                        .frame(width: 28, height: 28)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.horizontal, isRegular ? 24 : 16)
        .padding(.vertical, 10)
        .background(p.surface)
        .overlay(alignment: .bottom) {
            Rectangle().fill(accentBorder).frame(height: 1)
        }
    }

    private func resultText(_ result: RemoteCommandResult) -> String {
        switch result.status {
        case .started:
            return "Command running"
        case .done:
            return "Command completed"
        case .failed:
            return result.error.isEmpty
                ? "Command failed (exit \(result.exitCode))"
                : "Command failed: \(result.error)"
        }
    }

    private func emptyState(_ text: String) -> some View {
        let p = themeStore.palette
        return VStack(spacing: 10) {
            Spacer()
            Image("MaterialTerminal")
                .renderingMode(.template)
                .resizable()
                .scaledToFit()
                .frame(width: 34, height: 34)
                .foregroundStyle(p.textFaint)
            Text(text)
                .font(.system(size: 13))
                .foregroundStyle(p.textFaint)
                .multilineTextAlignment(.center)
            Spacer()
        }
        .padding(24)
        .frame(maxWidth: .infinity)
    }
}
