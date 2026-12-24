import type { Definition } from "@opencode/plugin/tui/plugin";

export const PRIMER_REQUEST_METADATA = { memento: { primer: true } } as const;

export function requestsProjectPrimer(metadata: unknown): boolean {
    return Boolean(
        metadata
        && typeof metadata === "object"
        && "memento" in metadata
        && metadata.memento
        && typeof metadata.memento === "object"
        && "primer" in metadata.memento
        && metadata.memento.primer === true,
    );
}

const ERROR_PREFIX = "Could not open a new chat with project memory: ";
let creation: Promise<void> | undefined;

export function createPrimerCommand(context: Parameters<Definition["setup"]>[0]) {
    return {
        id: "memento.new",
        title: "New chat with project memory",
        description: "Open a new chat that starts with this project's recent memory.",
        group: "Memento",
        palette: true as const,
        slash: { name: "memento-new" },
        async run() {
            if (creation) {
                return creation;
            }
            creation = (async () => {
                try {
                    const location = context.location ?? context.data.location.default();
                    const route = context.ui.router.current();
                    const sessionID = route?.type === "session" ? route.sessionID : undefined;
                    const currentSession = sessionID
                        ? context.data.session.get(sessionID)
                        : undefined;
                    const rootSessionID = sessionID ? context.data.session.root(sessionID) : undefined;
                    const rootSession = rootSessionID ? context.data.session.get(rootSessionID) : currentSession;
                    const selectedModel = context.ui.model.current();
                    const model = selectedModel
                        ? {
                            id: selectedModel.modelID,
                            providerID: selectedModel.providerID,
                            ...(selectedModel.variant === undefined ? {} : { variant: selectedModel.variant }),
                        }
                        : undefined;
                    const session = await context.client.session.create({
                        location: { directory: location.directory },
                        ...(rootSession?.agent === undefined ? {} : { agent: rootSession.agent }),
                        ...(model === undefined ? {} : { model }),
                        metadata: PRIMER_REQUEST_METADATA,
                    });
                    await context.ui.router.navigate({ type: "session", sessionID: session.id });
                    context.ui.toast.show({
                        message: "Your first message here will include this project's recent memory, if there is any.",
                        variant: "info",
                    });
                } catch (error) {
                    const message = error instanceof Error ? error.message : String(error);
                    context.ui.toast.show({ message: `${ERROR_PREFIX}${message}`, variant: "error" });
                }
            })().finally(() => {
                creation = undefined;
            });
            return creation;
        },
    };
}

const definition: Definition = {
    id: "memento",
    setup(context) {
        if (context.options.enabled === false) {
            return;
        }
        context.keymap.layer(() => ({
            mode: "global",
            commands: [createPrimerCommand(context)],
        }));
    },
};

export default definition;
