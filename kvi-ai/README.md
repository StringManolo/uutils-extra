# kvi-ai

The free code completion service that [KVI](../KVI.md) uses in Kyanite Linux. It is a Netlify function that accepts OpenAI-style chat completion requests and forwards them to third-party providers (Groq, NVIDIA, Google Gemini, OpenRouter and Cohere), trying another model when one fails. Models that fail are moved down the ranking.

- Endpoint: `POST https://kvi-ai.netlify.app/.netlify/functions/completion`
- Authentication: `Authorization: Bearer <key>`, compared with the `KVI_MASTERKEY` environment variable of the deployment.
- To deploy your own, set `KVI_MASTERKEY` and the provider keys (`GROQ_API_KEY`, `NVIDIA_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, `COHERE_API_KEY`).

> Your code is sent to those providers. Do not send secrets.

#### Deploy Status
[![Netlify Status](https://api.netlify.com/api/v1/badges/36ebb7db-999e-48c9-86bd-634c70241f6f/deploy-status)](https://app.netlify.com/projects/kvi-ai/deploys)

#### API test
```bash
root@kyanite:~ # curl -sS -X POST \
>   'https://kvi-ai.netlify.app/.netlify/functions/completion' \
>   -H 'Content-Type: application/json' \
>   -H 'Authorization: Bearer ***-****-**' \
>   -d '{
>     "messages": [
>       {
>         "role": "user",
>         "content": "fn hello() {"
>       }
>     ]
>   }'
{"id":"kvi-cb2afb83-8fee-4b24-9438-50e3efcffe78","object":"chat.completion","created":1796071334,"model":"kvi-ai","provider_model":"groq:qwen/qwen3.8-27b","choices":[{"index":0,"message":{"role":"assistant","content":"println!(\"Hello, world!\");\n}"},"finish_reason":"stop"}]}
```
