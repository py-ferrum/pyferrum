"""Optional authentication helpers for pyferrum applications."""

import base64
import inspect
import os
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass, field

from . import Identity, JsonResponse, Request


def _is_public_path(path: str, patterns: Sequence[str]) -> bool:
    for pattern in patterns:
        if pattern.endswith("/*"):
            prefix = pattern[:-2].rstrip("/")
            if path == prefix or path.startswith(prefix + "/"):
                return True
            continue
        pattern_parts = pattern.split("/")
        path_parts = path.split("/")
        if len(pattern_parts) == len(path_parts) and all(
            expected == actual or (expected.startswith("{") and expected.endswith("}"))
            for expected, actual in zip(pattern_parts, path_parts)
        ):
            return True
    return False


def _unauthorized(challenge: str):
    return JsonResponse(
        {"error": "unauthorized"},
        status_code=401,
        headers={"WWW-Authenticate": challenge},
    )


def _require_identity(value: object) -> Identity | None:
    if value is None:
        return None
    if not isinstance(value, Identity):
        raise TypeError("authentication verifier must return Identity or None")
    return value


@dataclass(frozen=True)
class ApiKeyAuth:
    """Rust-native API-key authentication.

    The key is compared against the value in the configured header. By default
    all paths are protected; ``public_paths`` can exempt paths.
    """

    secret: str = field(repr=False)
    identity: Identity
    header: str = "X-API-Key"
    public_paths: tuple[str, ...] = ()

    def __post_init__(self) -> None:
        if not self.secret:
            raise ValueError("API key cannot be empty")
        if not self.header:
            raise ValueError("API-key header cannot be empty")
        if not isinstance(self.identity, Identity):
            raise TypeError("API-key identity must be an Identity")
        if any(not path for path in self.public_paths):
            raise ValueError("public_paths cannot contain an empty path")

    @classmethod
    def from_env(
        cls,
        variable: str,
        *,
        identity: Identity,
        header: str = "X-API-Key",
        public_paths: Sequence[str] = (),
    ) -> "ApiKeyAuth":
        try:
            secret = os.environ[variable]
        except KeyError as error:
            raise ValueError(f"API-key environment variable {variable!r} is not set") from error
        return cls(
            secret=secret,
            header=header,
            identity=identity,
            public_paths=tuple(public_paths),
        )


class BasicAuth:
    """HTTP Basic authentication with an application-supplied verifier.

    ``verify(username, password)`` may be sync or async and must return a
    ``Identity`` for valid credentials or ``None`` otherwise.
    """

    def __init__(
        self,
        verify: Callable[[str, str], Identity | None | Awaitable[Identity | None]],
        *,
        realm: str = "pyferrum",
        public_paths: Sequence[str] = (),
    ) -> None:
        if not callable(verify):
            raise TypeError("verify must be callable")
        if not realm or '"' in realm or "\r" in realm or "\n" in realm:
            raise ValueError("realm must be non-empty and contain no quotes or newlines")
        self.verify = verify
        self.realm = realm
        self.public_paths = tuple(public_paths)

    def make_hook(self):
        async def authenticate(request: Request):
            if _is_public_path(request.path, self.public_paths):
                return None
            value = request.headers.get("authorization", "")
            scheme, separator, credentials = value.partition(" ")
            if scheme.lower() != "basic" or not separator or not credentials:
                return _unauthorized(f'Basic realm="{self.realm}"')
            try:
                decoded = base64.b64decode(credentials, validate=True).decode("utf-8")
                username, password = decoded.split(":", 1)
            except (ValueError, UnicodeDecodeError):
                return _unauthorized(f'Basic realm="{self.realm}"')
            if not username:
                return _unauthorized(f'Basic realm="{self.realm}"')

            identity = self.verify(username, password)
            if inspect.isawaitable(identity):
                identity = await identity
            identity = _require_identity(identity)
            if identity is None:
                return _unauthorized(f'Basic realm="{self.realm}"')
            return identity

        return authenticate


class BearerAuth:
    """Bearer-token authentication with an application-supplied verifier.

    ``verify(token)`` may be sync or async and must return an ``Identity`` for
    a valid token or ``None`` otherwise. The token can be opaque or JWT; this
    helper does not assume a token format.
    """

    def __init__(
        self,
        verify: Callable[[str], Identity | None | Awaitable[Identity | None]],
        *,
        public_paths: Sequence[str] = (),
    ) -> None:
        if not callable(verify):
            raise TypeError("verify must be callable")
        self.verify = verify
        self.public_paths = tuple(public_paths)

    def make_hook(self):
        async def authenticate(request: Request):
            if _is_public_path(request.path, self.public_paths):
                return None
            value = request.headers.get("authorization", "")
            scheme, separator, token = value.partition(" ")
            if (
                scheme.lower() != "bearer"
                or not separator
                or not token
                or any(character.isspace() for character in token)
            ):
                return _unauthorized("Bearer")

            identity = self.verify(token)
            if inspect.isawaitable(identity):
                identity = await identity
            identity = _require_identity(identity)
            if identity is None:
                return _unauthorized("Bearer")
            return identity

        return authenticate
