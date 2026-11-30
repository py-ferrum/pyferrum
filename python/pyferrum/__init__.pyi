from collections.abc import AsyncIterable, Callable, Iterable, Mapping
from os import PathLike
from typing import Any, TypeVar

from ._pyferrum_core import (
    Identity,
    Request,
    Response,
    ResponseContext,
    ServerSentEvent,
    StreamingResponse,
    _Ferrum,
    __version__,
)

__all__ = [
    "Ferrum",
    "Request",
    "Identity",
    "ResponseContext",
    "Response",
    "StreamingResponse",
    "JsonResponse",
    "TextResponse",
    "HtmlResponse",
    "XmlResponse",
    "CsvResponse",
    "FileResponse",
    "RedirectResponse",
    "ServerSentEvent",
    "EventSourceResponse",
    "run",
    "__version__",
]

F = TypeVar("F", bound=Callable[..., Any])

def JsonResponse(
    data: Any,
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def TextResponse(
    text: str,
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def HtmlResponse(
    html: str,
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def XmlResponse(
    xml: str,
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def CsvResponse(
    rows: Iterable[Iterable[Any]],
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def FileResponse(
    path: str | PathLike[str],
    filename: str | None = None,
    content_type: str | None = None,
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> Response: ...
def RedirectResponse(
    location: str,
    status_code: int = 302,
    headers: dict[str, str] | None = None,
) -> Response: ...
def EventSourceResponse(
    source: AsyncIterable[str | ServerSentEvent],
    status_code: int = 200,
    headers: dict[str, str] | None = None,
) -> StreamingResponse: ...

class Ferrum(_Ferrum):
    def __init__(
        self,
        server_name: str = "pyferrum/1.3.0",
        max_python_in_flight: int = 100,
    ) -> None: ...
    def get(self, path: str) -> Callable[[F], F]: ...
    def post(self, path: str) -> Callable[[F], F]: ...
    def put(self, path: str) -> Callable[[F], F]: ...
    def delete(self, path: str) -> Callable[[F], F]: ...
    def patch(self, path: str) -> Callable[[F], F]: ...
    def head(self, path: str) -> Callable[[F], F]: ...
    def options(self, path: str) -> Callable[[F], F]: ...
    def on_request(self, handler: F) -> F: ...
    def on_response(self, handler: F) -> F: ...
    def use_auth(self, authenticator: Any) -> None: ...
    def load_routes(
        self,
        route_file: str,
        python_handlers: Mapping[str, Callable[..., Any]] | None = None,
    ) -> int: ...
    def static_file(
        self,
        path: str,
        file_path: str,
        content_type: str = "application/octet-stream",
        method: str = "GET",
    ) -> None: ...
    def openapi_docs(self, spec_file: str | PathLike[str]) -> None: ...
    def redirect(
        self,
        path: str,
        location: str,
        status_code: int = 302,
    ) -> None: ...

def run(*args: Any, **kwargs: Any) -> None: ...
