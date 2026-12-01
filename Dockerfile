FROM python:3.12-slim
ENV PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1 AGENT_DATA_DIR=/app/data
WORKDIR /app
COPY requirements.txt requirements-memory.txt ./
RUN pip install --no-cache-dir -r requirements.txt -r requirements-memory.txt && useradd --create-home --uid 10001 agent && mkdir -p /app/data && chown agent:agent /app/data
COPY solvera_server ./solvera_server
COPY solvera_memory ./solvera_memory
USER agent
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/health', timeout=3)"
CMD ["python", "-m", "uvicorn", "solvera_server.api:create_app", "--factory", "--host", "0.0.0.0", "--port", "8000", "--workers", "1", "--timeout-graceful-shutdown", "10"]
