import Foundation

/// Each plugin has an ID for routing and lifecycle methods.
protocol Plugin: AnyObject {
    var pluginId: String { get }
    func start()
    func stop()
}
