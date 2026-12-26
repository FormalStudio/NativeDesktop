import AppKit
import SwiftUI

/// The rows of one `form()`, as the Rust side last described them, and the nd views each row
/// shows. Rust writes it through the C functions below; SwiftUI observes it.
@MainActor @Observable
final class NDFormModel {
    struct Row: Decodable, Identifiable {
        let id: Int64
        let label: String
        let help: String?
        let value: String?
        let enabled: Bool
        /// The whole row is a button.
        let activates: Bool
        /// Whether an expander's header is open; nil for any other row.
        let expanded: Bool?
        /// The slots its control and what is beside its label are in.
        let control: Int64?
        let leading: Int64?
        let accessory: Int64?
        /// The rows an open expander shows.
        let rows: [Row]

        /// Every slot in the row and the rows under it.
        var slots: [Int64] { [control, leading, accessory].compactMap(\.self) + rows.flatMap(\.slots) }
    }

    struct Section: Decodable, Identifiable {
        let id: Int64
        let title: String?
        let footer: String?
        let rows: [Row]
    }

    struct Page: Decodable {
        let title: String?
        let pinned: Bool
        let width: Double?
        let fades: Bool
        let sections: [Section]
    }

    var title: String?
    /// The title stays above the scrolling rows instead of scrolling with them.
    var pinned = false
    /// The widest the column of sections grows, centred in the form.
    var width: Double?
    var fades = false
    var sections: [Section] = []
    var slots: [Int64: Slot] = [:]
    @ObservationIgnored var onPress: ((Int64) -> Void)?

    struct Slot {
        let view: NSView
        /// The size nd laid the control out at; zero leaves it to the control.
        let size: CGSize
    }
}

/// A grouped `Form`: the system's settings rows, so metrics, separators, and light and dark
/// follow System Settings.
struct NDFormBody: View {
    let model: NDFormModel

    var body: some View {
        if model.pinned, let title = model.title {
            VStack(alignment: .leading, spacing: 0) {
                Text(title).font(.largeTitle.weight(.semibold)).padding([.horizontal, .top], 20)
                    .frame(maxWidth: model.width.map { CGFloat($0) } ?? .infinity, alignment: .leading)
                    .frame(maxWidth: .infinity)
                column(title: nil)
            }
        } else {
            column(title: model.title)
        }
    }

    /// The form, its rows no wider than the page asks. The margins are the scrolled content's, so
    /// the scroll bar stays at the form's edge.
    @ViewBuilder private func column(title: String?) -> some View {
        if let width = model.width {
            GeometryReader { form in
                // On top of the 20 pt a grouped form has beside its sections.
                let margin = max(0, (form.size.width - width) / 2 - 20)
                fading(title: title).contentMargins(.horizontal, margin, for: .scrollContent)
            }
        } else {
            fading(title: title)
        }
    }

    @ViewBuilder private func fading(title: String?) -> some View {
        if #available(macOS 26.0, *), model.fades {
            form(title: title).scrollEdgeEffectStyle(.soft, for: .all)
        } else {
            form(title: title)
        }
    }

    /// The grouped form. A title that scrolls with the rows goes above the first section's own
    /// header, inside it, so that header keeps the style every other section header has.
    private func form(title: String?) -> some View {
        Form {
            if let title, model.sections.isEmpty {
                Section {} header: { pageTitle(title) }
            }
            ForEach(model.sections) { section in
                Section {
                    ForEach(section.rows) { row in
                        if let expanded = row.expanded {
                            DisclosureGroup(
                                isExpanded: Binding(get: { expanded }, set: { _ in model.onPress?(row.id) })
                            ) {
                                ForEach(row.rows) { row in
                                    Divider()
                                    NDFormRow(model: model, row: row, nested: true)
                                }
                            } label: {
                                NDFormRow(model: model, row: row)
                            }
                        } else {
                            NDFormRow(model: model, row: row)
                        }
                    }
                } header: {
                    if let title, section.id == model.sections.first?.id {
                        VStack(alignment: .leading, spacing: 12) {
                            pageTitle(title)
                            if let header = section.title {
                                Text(header)
                            }
                        }
                    } else if let header = section.title {
                        Text(header)
                    }
                } footer: {
                    if let footer = section.footer {
                        Text(footer)
                    }
                }
            }
        }
        .formStyle(.grouped)
    }

    private func pageTitle(_ title: String) -> some View {
        Text(title).font(.largeTitle.weight(.semibold)).foregroundStyle(.primary).textCase(nil)
            .padding(.bottom, 8)
    }
}

struct NDFormRow: View {
    let model: NDFormModel
    let row: NDFormModel.Row
    /// One of an expander's, which SwiftUI sets close together inside a single row of the form.
    var nested = false

    var body: some View {
        if row.activates {
            // Under the row's own content, so a control in the row takes its own clicks.
            content.background {
                Button {
                    model.onPress?(row.id)
                } label: {
                    Color.clear.contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.horizontal, -10)
                .padding(.vertical, nested ? 0 : -10)
                .accessibilityLabel(row.label)
                .accessibilityValue(row.value ?? "")
                .accessibilityHint(row.help ?? "")
            }
            .disabled(!row.enabled)
        } else if row.expanded != nil {
            // `DisclosureGroup` opens from its triangle alone; the rest of the header is this one's.
            content.frame(maxWidth: .infinity).background {
                Color.clear.contentShape(Rectangle())
                    .padding([.top, .trailing], -10)
                    .padding(.bottom, row.expanded == true ? 0 : -10)
                    .onTapGesture { model.onPress?(row.id) }
            }
            .disabled(!row.enabled)
        } else {
            content
        }
    }

    /// The content lets clicks through to what takes the row's press under it.
    private var pressed: Bool { row.activates || row.expanded != nil }
    private var plain: Bool { row.leading == nil && row.accessory == nil }

    @ViewBuilder private var content: some View {
        if row.enabled {
            columns
        } else {
            columns.foregroundStyle(.tertiary)
        }
    }

    private var columns: some View {
        Group {
            if row.leading != nil {
                // `LabeledContent` would align the value with the first line of a tall label.
                HStack(spacing: 8) {
                    label
                    Spacer(minLength: 8)
                    trailing
                }
            } else {
                LabeledContent {
                    trailing
                } label: {
                    label
                }
            }
        }
        .padding(.vertical, nested ? 6 : 0)
    }

    private var trailing: some View {
        HStack(spacing: 8) {
            if let value = row.value {
                Text(value).foregroundStyle(.secondary).allowsHitTesting(false)
                    .accessibilityHidden(row.activates)
            }
            slot(row.control)
            if row.activates {
                Image(systemName: "chevron.forward").font(.footnote.weight(.semibold))
                    .foregroundStyle(.tertiary).allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }

    @ViewBuilder private var label: some View {
        if plain {
            // `LabeledContent` sets the second of two texts as the first one's subtitle.
            text(row.label)
            if let help = row.help {
                text(help)
            }
        } else {
            HStack(spacing: 10) {
                slot(row.leading).allowsHitTesting(!pressed)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        text(row.label)
                        slot(row.accessory)
                    }
                    if let help = row.help {
                        text(help).font(.subheadline).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    /// The button of a button row speaks for its texts.
    private func text(_ text: String) -> some View {
        Text(text).allowsHitTesting(!pressed).accessibilityHidden(row.activates)
    }

    @ViewBuilder private func slot(_ id: Int64?) -> some View {
        if let id, let slot = model.slots[id] {
            NDSlot(view: slot.view, size: slot.size).id(ObjectIdentifier(slot.view))
                // SwiftUI hands its control size to a hosted control; Settings rows hold mini
                // switches.
                .controlSize(slot.view is NSSwitch ? .mini : .regular)
        }
    }
}

/// An nd control inside a row. The view stays nd's; SwiftUI places it.
struct NDSlot: NSViewRepresentable {
    let view: NSView
    let size: CGSize

    func makeNSView(context: Context) -> NSView { view }

    func updateNSView(_ nsView: NSView, context: Context) {}

    /// The app's own width or height where its style set one, the control's fitting size
    /// otherwise.
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSView, context: Context) -> CGSize? {
        let fitting = nsView.fittingSize
        return CGSize(width: max(size.width, fitting.width), height: max(size.height, fitting.height))
    }
}

final class NDFormHost: NSHostingView<NDFormBody> {
    let model: NDFormModel

    init(model: NDFormModel) {
        self.model = model
        super.init(rootView: NDFormBody(model: model))
    }

    @MainActor required init(rootView: NDFormBody) {
        self.model = rootView.model
        super.init(rootView: rootView)
    }

    @MainActor @preconcurrency required init?(coder: NSCoder) {
        fatalError("NDFormHost is built in code")
    }
}

@MainActor
private func host(_ view: UnsafeMutableRawPointer) -> NDFormHost {
    Unmanaged<NDFormHost>.fromOpaque(view).takeUnretainedValue()
}

/// Returns a +1 retained `NSHostingView`; the caller releases it.
@MainActor @_cdecl("nd_swift_form_create")
public func ndSwiftFormCreate() -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(NDFormHost(model: NDFormModel())).toOpaque()
}

/// Replaces the page from the JSON of an `NDFormModel.Page`. Malformed JSON keeps the last page.
@MainActor @_cdecl("nd_swift_form_set")
public func ndSwiftFormSet(_ view: UnsafeMutableRawPointer, _ json: UnsafePointer<CChar>) {
    let data = Data(String(cString: json).utf8)
    guard let page = try? JSONDecoder().decode(NDFormModel.Page.self, from: data) else { return }
    let model = host(view).model
    model.title = page.title
    model.pinned = page.pinned
    model.width = page.width
    model.fades = page.fades
    model.sections = page.sections
    let shown = Set(page.sections.flatMap { $0.rows.flatMap(\.slots) })
    model.slots = model.slots.filter { shown.contains($0.key) }
}

/// Calls `pressed` with `context` and the row's id when the user presses a row that is a button or
/// an expander's header, until it is called again: `context` is valid that long.
@MainActor @_cdecl("nd_swift_form_on_press")
public func ndSwiftFormOnPress(
    _ view: UnsafeMutableRawPointer, _ context: UnsafeMutableRawPointer?,
    _ pressed: (@convention(c) (UnsafeMutableRawPointer?, Int64) -> Void)?
) {
    host(view).model.onPress = pressed.map { pressed in { pressed(context, $0) } }
}

/// Shows `child` (an `NSView`, not retained by the caller's call) in the rows' slot `row` at least
/// `width` by `height`; null clears it.
@MainActor @_cdecl("nd_swift_form_set_slot")
public func ndSwiftFormSetSlot(
    _ view: UnsafeMutableRawPointer, _ row: Int64, _ child: UnsafeMutableRawPointer?, _ width: Double,
    _ height: Double
) {
    let model = host(view).model
    if let child {
        let nsView = Unmanaged<NSView>.fromOpaque(child).takeUnretainedValue()
        model.slots[row] = NDFormModel.Slot(view: nsView, size: CGSize(width: width, height: height))
    } else {
        model.slots[row] = nil
    }
}
