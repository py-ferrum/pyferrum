from collections.abc import AsyncIterable, Callable, Iterable, Mapping
from os import PathLike
from typing import Any

__version__: str

class Identity:
    def __init__(self, id: Any, claims: Mapping[str, Any] | None = None) -> None: ...
    @property
    def id(self) -> str: ...
    @property
    def claims(self) -> Any: ...
    def to_dict(self) -> dict[str, Any]: ...

class Request:
    @property
    def method(self) -> str: ...
    @property
    def path(self) -> str: ...
    @property
    def query_string(self) -> str: ...
    @property
    def query_params(self) -> dict[str, str]: ...
    @property
    def path_params(self) -> dict[str, str]: ...
    @property
    def headers(self) -> dict[str, str]: ...
    @property
    def body(self) -> bytes: ...
    @property
    def remote_addr(self) -> str | None: ...
    @property
    def scheme(self) -> str: ...
    @property
    def identity(self) -> Identity | None: ...
    def text(self) -> str: ...
    def json(self) -> Any: ...

class Response:
    def __init__(
        self,
        body: bytes,
        status_code: int = 200,
        content_type: str = "application/json",
        headers: dict[str, str] | None = None,
    ) -> None: ...
    @staticmethod
    def json(
        data: Any,
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def text(
        text: str,
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def html(
        html: str,
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def xml(
        xml: str,
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def csv(
        rows: Iterable[Iterable[Any]],
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def file(
        path: str | PathLike[str],
        filename: str | None = None,
        content_type: str | None = None,
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def redirect(
        location: str,
        status_code: int = 302,
        headers: dict[str, str] | None = None,
    ) -> Response: ...
    @staticmethod
    def event_source(
        source: AsyncIterable[str | ServerSentEvent],
        status_code: int = 200,
        headers: dict[str, str] | None = None,
    ) -> StreamingResponse: ...
    @property
    def status_code(self) -> int: ...
    @property
    def body(self) -> bytes: ...
    @property
    def content_type(self) -> str: ...
    @property
    def headers(self) -> dict[str, str]: ...

class ServerSentEvent:
    def __init__(
        self,
        data: str,
        event: str | None = None,
        id: str | None = None,
        retry: int | None = None,
    ) -> None: ...
    @property
    def data(self) -> str: ...
    @property
    def event(self) -> str | None: ...
    @property
    def id(self) -> str | None: ...
    @property
    def retry(self) -> int | None: ...
    def encode(self) -> str: ...

class StreamingResponse:
    def __init__(
        self,
        source: AsyncIterable[bytes | str],
        status_code: int = 200,
        content_type: str = "application/octet-stream",
        headers: dict[str, str] | None = None,
    ) -> None: ...

class ResponseContext:
    @property
    def status_code(self) -> int: ...
    @status_code.setter
    def status_code(self, value: int) -> None: ...
    @property
    def headers(self) -> dict[str, str]: ...

class _Ferrum:
    def __init__(
        self,
        server_name: str = "pyferrum/1.3.0",
        max_python_in_flight: int = 100,
    ) -> None: ...
    def route_count(self) -> int: ...
    def run(self, *args: Any, **kwargs: Any) -> None: ...
