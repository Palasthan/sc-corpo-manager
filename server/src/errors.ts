import type { ContentfulStatusCode } from "hono/utils/http-status";

export class ApiError extends Error {
  readonly status: ContentfulStatusCode;
  readonly code: string;
  readonly extra?: Record<string, unknown>;

  constructor(
    status: ContentfulStatusCode,
    code: string,
    message: string,
    extra?: Record<string, unknown>
  ) {
    super(message);
    this.status = status;
    this.code = code;
    this.extra = extra;
  }

  toBody(): Record<string, unknown> {
    return {
      ...(this.extra ?? {}),
      error: {
        code: this.code,
        message: this.message,
      },
    };
  }
}

export function badRequest(message: string, code = "bad_request"): ApiError {
  return new ApiError(400, code, message);
}

export function unauthorized(
  message = "Jeton membre invalide ou révoqué.",
  code = "invalid_token"
): ApiError {
  return new ApiError(401, code, message);
}

export function forbidden(message = "Accès refusé.", code = "forbidden"): ApiError {
  return new ApiError(403, code, message);
}

export function notFound(message = "Ressource introuvable.", code = "not_found"): ApiError {
  return new ApiError(404, code, message);
}

export function conflict(
  code: string,
  message: string,
  extra?: Record<string, unknown>
): ApiError {
  return new ApiError(409, code, message, extra);
}

export function unprocessable(message: string, code = "validation_error"): ApiError {
  return new ApiError(422, code, message);
}
