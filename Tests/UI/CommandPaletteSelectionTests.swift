import Foundation
@testable import GhosthubUI
import Testing

struct CommandPaletteSelectionTests {
    private static let ids = ["a", "b", "c"]

    @Test("arrows step through the rows and wrap", arguments: [
        (nil, CommandPaletteSelection.Direction.down, "a"),
        ("a", .down, "b"),
        ("c", .down, "a"),
        (nil, .up, "c"),
        ("b", .up, "a"),
        ("a", .up, "c"),
    ] as [(String?, CommandPaletteSelection.Direction, String)])
    func arrows(
        from selected: String?, direction: CommandPaletteSelection.Direction, expected: String
    ) {
        #expect(CommandPaletteSelection.moved(
            from: selected, direction: direction, in: Self.ids
        ) == expected)
    }

    @Test("an empty list has nothing to select")
    func emptyList() {
        #expect(CommandPaletteSelection.moved(from: nil, direction: .down, in: []) == nil)
        #expect(CommandPaletteSelection.moved(from: "a", direction: .up, in: []) == nil)
        #expect(CommandPaletteSelection.resolved(selectedID: nil, in: []) == nil)
    }

    @Test("Return runs the first row until an arrow key selects one")
    func returnWithoutSelection() {
        #expect(CommandPaletteSelection.resolved(selectedID: nil, in: Self.ids) == "a")
    }

    @Test("Return follows the selected row when a refresh moves it")
    func selectionMoves() {
        #expect(CommandPaletteSelection.resolved(
            selectedID: "b", in: ["new", "a", "b", "c"]
        ) == "b")
        #expect(CommandPaletteSelection.moved(
            from: "b", direction: .down, in: ["new", "a", "b", "c"]
        ) == "c")
    }

    @Test("Return does nothing when a refresh removed the selected row")
    func selectionRemoved() {
        #expect(CommandPaletteSelection.resolved(selectedID: "b", in: ["a", "c"]) == nil)
        #expect(CommandPaletteSelection.moved(
            from: "b", direction: .down, in: ["a", "c"]
        ) == "a")
    }
}
