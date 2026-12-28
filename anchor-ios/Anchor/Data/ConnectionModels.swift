import Foundation

enum ConnectionStatus: String {
    case disconnected
    case connecting
    case connected
}

struct ConnectionState {
    var status: ConnectionStatus = .disconnected
    var host: String = ""
    var port: Int = 0
    var error: String? = nil
}
