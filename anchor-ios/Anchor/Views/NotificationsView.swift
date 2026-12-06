import SwiftUI
import UserNotifications

struct NotificationsView: View {
    @EnvironmentObject private var themeStore: ThemeStore
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var notificationPlugin: NotificationPlugin

    private var isRegular: Bool { horizontalSizeClass == .regular }

    var body: some View {
        let p = themeStore.palette
        VStack(spacing: 0) {
            if !notificationPlugin.notifications.isEmpty {
                HStack {
                    Text("Notifications (\(notificationPlugin.notifications.count))")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(p.textPrimary)
                    Spacer()
                    AnchorSecondaryButton(title: "Clear") {
                        notificationPlugin.clearHistory()
                    }
                }
                .padding(.horizontal, isRegular ? 24 : 16)
                .padding(.vertical, 12)
                .background(p.bg)

                AnchorDivider()
            }

            permissionNotice

            if notificationPlugin.notifications.isEmpty {
                Spacer()
                VStack(spacing: 10) {
                    Image("MaterialNotifications")
                        .renderingMode(.template)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 34, height: 34)
                        .foregroundStyle(p.textFaint)
                    Text("No desktop notifications yet")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(p.textPrimary)
                    Text("New desktop notifications will appear here.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.textFaint)
                }
                .padding(24)
                Spacer()
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(notificationPlugin.notifications) { notification in
                            NotificationRow(notification: notification)
                        }
                    }
                    .padding(.horizontal, isRegular ? 24 : 16)
                    .padding(.vertical, 8)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(p.bg)
        .onAppear { notificationPlugin.refreshAuthorizationStatus() }
    }

    @ViewBuilder
    private var permissionNotice: some View {
        switch notificationPlugin.authorizationStatus {
        case .notDetermined:
            notice(
                text: "Allow alerts to show desktop notifications outside Anchor.",
                button: "Allow",
                action: notificationPlugin.requestAuthorization
            )
        case .denied:
            notice(
                text: "Alerts are off. Notifications still appear in this list.",
                button: "Settings",
                action: notificationPlugin.openSystemSettings
            )
        default:
            EmptyView()
        }
    }

    private func notice(text: String, button: String, action: @escaping () -> Void) -> some View {
        let p = themeStore.palette
        return HStack(spacing: 12) {
            Text(text)
                .font(.system(size: 12))
                .foregroundStyle(p.textMuted)
            Spacer(minLength: 8)
            AnchorSecondaryButton(title: button, action: action)
        }
        .padding(.horizontal, isRegular ? 24 : 16)
        .padding(.vertical, 10)
        .background(p.surface)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }
}

private struct NotificationRow: View {
    @EnvironmentObject private var themeStore: ThemeStore
    let notification: DesktopNotification

    var body: some View {
        let p = themeStore.palette
        let headerText: String = {
            if notification.title.isEmpty {
                return notification.applicationName
            }
            if notification.applicationName.isEmpty {
                return notification.title
            }
            return "\(notification.applicationName) — \(notification.title)"
        }()

        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(headerText)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(p.textPrimary)
                    .lineLimit(1)
                Spacer(minLength: 8)
                Text(notification.postedAt, style: .time)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.textFaint)
            }
            if !notification.body.isEmpty {
                Text(notification.body)
                    .font(.system(size: 12.5))
                    .foregroundStyle(p.textFaint)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .overlay(alignment: .bottom) {
            Rectangle().fill(p.border).frame(height: 1)
        }
    }
}
