import Foundation
import Combine

/// All plugins subscribe to the shared `events` publisher.
class MessageBroker {
    let events = PassthroughSubject<AnchorEvent, Never>()

    func send(_ event: AnchorEvent) {
        events.send(event)
    }
}
