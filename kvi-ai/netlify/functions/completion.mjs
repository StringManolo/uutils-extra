const SYSTEM_PROMPT = `You are Kvi AI, an inline code completion engine.

Continue the user's code naturally from the cursor position.

RULES:
- Return ONLY the text to insert at the cursor.
- Never explain your answer.
- Never use Markdown fences.
- Never repeat code that already exists.
- Preserve language, style, indentation and conventions.
- Use code before and after the cursor as context.
- Prefer concise, syntactically valid completions.
- Do not add comments unless they are part of the natural completion.
- If no useful completion is possible, return an empty response.`;

const MODELS = [
  // Groq
  { provider: "groq", model: "openai/gpt-oss-20b" },
  { provider: "groq", model: "qwen/qwen3.8-27b" },
  { provider: "groq", model: "openai/gpt-oss-120b" },

  // NVIDIA NIM
  { provider: "nvidia", model: "nvidia/nemotron-3.5-lightning-30b-a3b" },
  { provider: "nvidia", model: "nvidia/nemotron-3.5-super-vl-120b-a12b" },
  { provider: "nvidia", model: "nvidia/nemotron-3-ultra-550b-a55b" },

  // Gemini
  { provider: "gemini", model: "gemini-3.5-flash-lite" },
  { provider: "gemini", model: "gemini-3.1-flash-lite" },

  // OpenRouter
  { provider: "openrouter", model: "nvidia/nemotron-3.5-lightning:free" },
  { provider: "openrouter", model: "recursive/flint-v1.0:free" },
  { provider: "openrouter", model: "nvidia/nemotron-3.5-super-vl:free" },
  { provider: "openrouter", model: "nvidia/nemotron-3-ultra-550b-a55b:free" },
  { provider: "openrouter", model: "baidu/ernie-5.5-flash-preview:free" },
  { provider: "openrouter", model: "openrouter/free" },

  // Cohere
  { provider: "cohere", model: "command-a-plus-05-2026" },
];

const PROVIDERS = {
  groq: {
    url: "https://api.groq.com/openai/v1/chat/completions",
    key: "GROQ_API_KEY",
  },
  nvidia: {
    url: "https://integrate.api.nvidia.com/v1/chat/completions",
    key: "NVIDIA_API_KEY",
  },
  openrouter: {
    url: "https://openrouter.ai/api/v1/chat/completions",
    key: "OPENROUTER_API_KEY",
  },
  cohere: {
    url: "https://api.cohere.com/compatibility/v1/chat/completions",
    key: "COHERE_API_KEY",
  },
};

const MAX_BODY_BYTES = 48 * 1024;
const MAX_TOKENS = 256;
const MAX_ATTEMPTS = 8;
const ATTEMPT_TIMEOUT_MS = 5500;

function json(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Headers": "Content-Type, Authorization",
      "Access-Control-Allow-Methods": "POST, OPTIONS",
    },
  });
}

function extractText(data) {
  return data?.choices?.[0]?.message?.content ?? "";
}

function prepareMessages(body) {
  let messages = Array.isArray(body.messages)
    ? body.messages.map(m => ({
        role: m.role,
        content: m.content,
      }))
    : [{
        role: "user",
        content: String(body.prompt ?? ""),
      }];

  const systemIndex = messages.findIndex(m => m.role === "system");

  if (systemIndex >= 0) {
    messages[systemIndex] = {
      ...messages[systemIndex],
      content: `${SYSTEM_PROMPT}\n\n${messages[systemIndex].content ?? ""}`,
    };
  } else {
    messages.unshift({
      role: "system",
      content: SYSTEM_PROMPT,
    });
  }

  return messages;
}

async function requestOpenAICompatible(provider, model, messages) {
  const config = PROVIDERS[provider];
  const apiKey = process.env[config.key];

  if (!apiKey) {
    throw new Error(`Missing ${config.key}`);
  }

  const headers = {
    "Content-Type": "application/json",
    "Authorization": `Bearer ${apiKey}`,
  };

  if (provider === "openrouter") {
    headers["HTTP-Referer"] = process.env.SITE_URL || "https://kvi-ai.netlify.app";
    headers["X-Title"] = "Kvi AI";
  }

  const response = await fetch(config.url, {
    method: "POST",
    headers,
    signal: AbortSignal.timeout(ATTEMPT_TIMEOUT_MS),
    body: JSON.stringify({
      model,
      messages,
      max_tokens: MAX_TOKENS,
      temperature: 0.15,
      stream: false,
    }),
  });

  const data = await response.json().catch(() => ({}));

  if (!response.ok) {
    throw new Error(`${provider}/${model}: HTTP ${response.status}`);
  }

  const content = extractText(data);

  if (typeof content !== "string") {
    throw new Error("Invalid completion response");
  }

  return content;
}

async function requestGemini(model, messages) {
  const apiKey = process.env.GEMINI_API_KEY;

  if (!apiKey) {
    throw new Error("Missing GEMINI_API_KEY");
  }

  const system = messages
    .filter(m => m.role === "system")
    .map(m => typeof m.content === "string" ? m.content : "")
    .join("\n\n");

  const contents = messages
    .filter(m => m.role !== "system")
    .map(m => ({
      role: m.role === "assistant" ? "model" : "user",
      parts: [{
        text: typeof m.content === "string"
          ? m.content
          : JSON.stringify(m.content),
      }],
    }));

  const url =
    `https://generativelanguage.googleapis.com/v1beta/models/` +
    `${encodeURIComponent(model)}:generateContent?key=${encodeURIComponent(apiKey)}`;

  const response = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    signal: AbortSignal.timeout(ATTEMPT_TIMEOUT_MS),
    body: JSON.stringify({
      systemInstruction: {
        parts: [{ text: system }],
      },
      contents,
      generationConfig: {
        maxOutputTokens: MAX_TOKENS,
        temperature: 0.15,
      },
    }),
  });

  const data = await response.json().catch(() => ({}));

  if (!response.ok) {
    throw new Error(`gemini/${model}: HTTP ${response.status}`);
  }

  const content = data?.candidates?.[0]?.content?.parts
    ?.map(p => p.text ?? "")
    .join("") ?? "";

  if (typeof content !== "string") {
    throw new Error("Invalid Gemini response");
  }

  return content;
}

async function requestModel(entry, messages) {
  if (entry.provider === "gemini") {
    return requestGemini(entry.model, messages);
  }

  return requestOpenAICompatible(entry.provider, entry.model, messages);
}

export default async function handler(req) {
  if (req.method === "OPTIONS") {
    return json({});
  }

  if (req.method !== "POST") {
    return json({ error: "Method not allowed" }, 405);
  }

  // Shared marker. This is NOT strong authentication:
  // clients can extract it from their configuration.
  const expectedKey = process.env.KVI_MASTERKEY;

  if (!expectedKey) {
    return json({ error: "Gateway not configured" }, 503);
  }

  const suppliedKey = req.headers.get("authorization") || "";

  if (suppliedKey !== `Bearer ${expectedKey}`) {
    return json({ error: "Unauthorized" }, 401);
  }

  const rawBody = await req.text();

  if (new TextEncoder().encode(rawBody).length > MAX_BODY_BYTES) {
    return json({ error: "Request too large" }, 413);
  }

  let body;

  try {
    body = JSON.parse(rawBody);
  } catch {
    return json({ error: "Invalid JSON" }, 400);
  }

  if (!Array.isArray(body.messages) && typeof body.prompt !== "string") {
    return json({ error: "Missing messages or prompt" }, 400);
  }

  const messages = prepareMessages(body);

  // Random starting point distributes requests across the complete pool.
  // Subsequent entries are tried as fallbacks.
  const start = Math.floor(Math.random() * MODELS.length);
  const attempts = Math.min(MAX_ATTEMPTS, MODELS.length);

  const errors = [];

  for (let i = 0; i < attempts; i++) {
    const entry = MODELS[(start + i) % MODELS.length];

    try {
      const content = await requestModel(entry, messages);

      return json({
        id: `kvi-${Date.now()}`,
        object: "chat.completion",
        created: Math.floor(Date.now() / 1000),
        model: "kvi-ai",
        choices: [{
          index: 0,
          message: {
            role: "assistant",
            content,
          },
          finish_reason: "stop",
        }],
      });
    } catch (error) {
      // Keep internal errors out of the client response.
      errors.push(`${entry.provider}/${entry.model}: ${error.message}`);
    }
  }

  console.error("Kvi AI: all attempted models failed", errors);

  return json({
    error: {
      message: "All completion providers are currently unavailable.",
      type: "server_error",
    },
  }, 503);
}
