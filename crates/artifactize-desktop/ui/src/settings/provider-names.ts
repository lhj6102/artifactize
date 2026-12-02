// The built-in API providers' names as Settings and Chat show them; a custom provider shows by
// its own name.
import type { Provider } from "../ipc/client";

export const PROVIDER_NAMES: Record<Provider, string> = {
  openai: "OpenAI",
  anthropic: "Anthropic",
  gemini: "Gemini API",
};

/** A provider's name as shown: a built-in one's, else the custom provider's own. */
export const providerName = (provider: string): string => PROVIDER_NAMES[provider as Provider] ?? provider;
