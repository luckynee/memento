const STOPWORDS = new Set([
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "can", "did", "do", "does", "for", "from",
    "had", "has", "have", "in", "into", "is", "it", "its", "of", "on", "or", "our", "that", "the", "their",
    "them", "then", "there", "these", "this", "to", "was", "we", "were", "what", "when", "which", "with", "you",
    "your",
    "recalled", "earlier", "sessions", "session", "memory", "memories", "stored", "decided", "decision", "agreed",
    "remains", "separately", "keep", "using", "remember", "noted", "previously",
]);

const MIN_TOKEN_LENGTH = 2;
const SHORT_ITEM_TOKENS = 8;
const ECHO_OVERLAP_THRESHOLD = 0.75;

export function echoTokenSet(text: string): Set<string> {
    const lowered = text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
    const tokens = new Set<string>();
    for (const token of lowered.match(/[a-z0-9_]+/g) ?? []) {
        if (token.length >= MIN_TOKEN_LENGTH && !STOPWORDS.has(token)) {
            tokens.add(token);
        }
    }
    return tokens;
}

export function isRecallEcho(item: string, recalled: string): boolean {
    const itemTokens = echoTokenSet(item);
    if (itemTokens.size < SHORT_ITEM_TOKENS) {
        return true;
    }
    const recalledTokens = echoTokenSet(recalled);
    let shared = 0;
    for (const token of itemTokens) {
        if (recalledTokens.has(token)) {
            shared += 1;
        }
    }
    return shared / itemTokens.size >= ECHO_OVERLAP_THRESHOLD;
}
