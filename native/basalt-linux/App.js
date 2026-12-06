import React, { useCallback, useEffect, useRef, useState } from 'react'
import {
  Linking,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native'
import { BridgeClient, parseBridgeUrl } from './src/bridge'

function shortOid(value) {
  return typeof value === 'string' ? value.slice(0, 10) : 'unknown'
}

function formatCount(value) {
  return `${value ?? 0}`
}

function Section({ title, children }) {
  return (
    <View style={styles.section}>
      <Text style={styles.sectionTitle}>{title}</Text>
      {children}
    </View>
  )
}

function RepositoryItem({ path, selected, onPress }) {
  const name = path.split('/').filter(Boolean).pop() || path
  return (
    <Pressable
      accessibilityRole="button"
      onPress={() => onPress(path)}
      style={[styles.repositoryItem, selected && styles.repositoryItemSelected]}
    >
      <Text style={styles.repositoryName}>{name}</Text>
      <Text numberOfLines={1} style={styles.repositoryPath}>
        {path}
      </Text>
    </Pressable>
  )
}

export default function App() {
  const [bridgeUrl, setBridgeUrl] = useState('')
  const [repositoryPathInput, setRepositoryPathInput] = useState('')
  const [client, setClient] = useState(null)
  const clientRef = useRef(null)
  const [status, setStatus] = useState(
    'Paste the URL printed by desktop-rs serve'
  )
  const [repositories, setRepositories] = useState([])
  const [selectedPath, setSelectedPath] = useState(null)
  const [snapshot, setSnapshot] = useState(null)
  const [branches, setBranches] = useState([])
  const [commits, setCommits] = useState([])
  const [diffText, setDiffText] = useState('')
  const [loadingRepository, setLoadingRepository] = useState(false)

  const loadRepository = useCallback(async (bridge, path) => {
    setLoadingRepository(true)
    setSelectedPath(path)
    try {
      const [nextSnapshot, nextBranches, nextHistory, nextDiff] =
        await Promise.all([
          bridge.request('snapshot', { repository_path: path }),
          bridge.request('branch_list', { repository_path: path }),
          bridge.request('history', { repository_path: path, limit: 8 }),
          bridge.request('diff', { repository_path: path }),
        ])
      setSnapshot(nextSnapshot)
      setBranches(Array.isArray(nextBranches) ? nextBranches : [])
      setCommits(Array.isArray(nextHistory?.commits) ? nextHistory.commits : [])
      setDiffText(nextDiff?.stdout ?? '')
      setStatus('Connected. Repository data loaded through Rust RPC.')
    } catch (error) {
      setStatus(error instanceof Error ? error.message : String(error))
    } finally {
      setLoadingRepository(false)
    }
  }, [])

  const connectWithUrl = useCallback(
    async value => {
      const parsed = parseBridgeUrl(value)
      if (!parsed) {
        setStatus('Expected a URL like http://127.0.0.1:PORT/#token=...')
        return
      }
      clientRef.current?.close()
      clientRef.current = null
      setClient(null)
      setRepositories([])
      setSelectedPath(null)
      setSnapshot(null)
      setBranches([])
      setCommits([])
      setDiffText('')
      setStatus('Connecting to the Rust bridge…')
      try {
        const bridge = new BridgeClient(parsed)
        await bridge.connect()
        const repositoryList = await bridge.request('list_repositories')
        const records = Array.isArray(repositoryList?.records)
          ? repositoryList.records
          : []
        const paths = records
          .map(record => record?.path)
          .filter(path => typeof path === 'string')
        clientRef.current = bridge
        setClient(bridge)
        setRepositories(paths)
        const preferred =
          typeof repositoryList?.selected === 'string' &&
          paths.includes(repositoryList.selected)
            ? repositoryList.selected
            : paths[0]
        if (preferred) {
          await loadRepository(bridge, preferred)
        } else {
          setStatus('Connected. No registered repositories were returned.')
        }
      } catch (error) {
        setStatus(error instanceof Error ? error.message : String(error))
      }
    },
    [loadRepository]
  )

  useEffect(() => {
    let active = true
    Linking.getInitialURL()
      .then(url => {
        if (!active || !url || !parseBridgeUrl(url)) return
        setBridgeUrl(url)
        connectWithUrl(url)
      })
      .catch(() => {})
    return () => {
      active = false
    }
  }, [connectWithUrl])

  const connect = useCallback(
    () => connectWithUrl(bridgeUrl),
    [bridgeUrl, connectWithUrl]
  )

  const openRepositoryPath = useCallback(async () => {
    const path = repositoryPathInput.trim()
    if (!client || !path) return
    setLoadingRepository(true)
    try {
      const opened = await client.request('open_repository', { path })
      const repositoryList = await client.request('list_repositories')
      const records = Array.isArray(repositoryList?.records)
        ? repositoryList.records
        : []
      const paths = records
        .map(record => record?.path)
        .filter(recordPath => typeof recordPath === 'string')
      setRepositories(paths)
      await loadRepository(
        client,
        typeof opened?.root === 'string' ? opened.root : path
      )
    } catch (error) {
      setStatus(error instanceof Error ? error.message : String(error))
    } finally {
      setLoadingRepository(false)
    }
  }, [client, loadRepository, repositoryPathInput])

  const selectRepository = useCallback(
    path => {
      if (client) loadRepository(client, path)
    },
    [loadRepository]
  )

  return (
    <View style={styles.root}>
      <ScrollView style={styles.scroll} contentContainerStyle={styles.content}>
        <Text style={styles.eyebrow}>Experimental Basalt/GTK shell</Text>
        <Text style={styles.title}>GitHub Desktop Rust</Text>
        <Text style={styles.description}>
          Linux-native evaluation prototype using React Native widgets and the
          production Rust bridge. The Tao/Wry WebView remains the supported
          desktop shell.
        </Text>

        <View style={styles.card}>
          <Text style={styles.label}>Rust bridge URL</Text>
          <TextInput
            value={bridgeUrl}
            onChangeText={setBridgeUrl}
            placeholder="http://127.0.0.1:PORT/#token=..."
            placeholderTextColor="#768390"
            autoCapitalize="none"
            autoCorrect={false}
            secureTextEntry={true}
            style={styles.input}
          />
          <Pressable
            accessibilityRole="button"
            onPress={connect}
            style={styles.button}
          >
            <Text style={styles.buttonText}>Connect and load repository</Text>
          </Pressable>
          <Text style={styles.status}>{status}</Text>
        </View>

        {repositories.length > 0 ? (
          <Section title="Registered repositories">
            {repositories.map(path => (
              <RepositoryItem
                key={path}
                path={path}
                selected={path === selectedPath}
                onPress={selectRepository}
              />
            ))}
          </Section>
        ) : null}

        {client ? (
          <Section title="Open repository path">
            <TextInput
              value={repositoryPathInput}
              onChangeText={setRepositoryPathInput}
              placeholder="/path/to/repository"
              placeholderTextColor="#768390"
              autoCapitalize="none"
              autoCorrect={false}
              style={styles.input}
            />
            <Pressable
              accessibilityRole="button"
              onPress={openRepositoryPath}
              style={styles.button}
            >
              <Text style={styles.buttonText}>Open path through Rust</Text>
            </Pressable>
          </Section>
        ) : null}

        {snapshot ? (
          <Section title="Repository snapshot">
            <Text style={styles.value}>Path: {snapshot.root}</Text>
            <Text style={styles.value}>Branch: {snapshot.branch}</Text>
            <Text style={styles.value}>
              HEAD: {shortOid(snapshot.head)} · ahead{' '}
              {formatCount(snapshot.ahead)} · behind{' '}
              {formatCount(snapshot.behind)}
            </Text>
            <Text style={styles.value}>
              Changed files:{' '}
              {Array.isArray(snapshot.files) ? snapshot.files.length : 0}
              {loadingRepository ? ' · refreshing…' : ''}
            </Text>
            {Array.isArray(snapshot.files)
              ? snapshot.files.slice(0, 8).map(file => (
                  <Text
                    key={`${file.display_path}-${file.index}-${file.worktree}`}
                    style={styles.muted}
                  >
                    {file.index}/{file.worktree} {file.display_path}
                  </Text>
                ))
              : null}
          </Section>
        ) : null}

        {branches.length > 0 ? (
          <Section title={`Branches (${branches.length})`}>
            {branches.slice(0, 10).map(branch => (
              <Text
                key={branch.ref ?? branch.name}
                style={branch.current ? styles.currentBranch : styles.value}
              >
                {branch.current ? '● ' : '○ '}
                {branch.name} · {shortOid(branch.oid)}
              </Text>
            ))}
            {branches.length > 10 ? (
              <Text style={styles.muted}>Showing 10 of {branches.length}.</Text>
            ) : null}
          </Section>
        ) : null}

        {commits.length > 0 ? (
          <Section title="Recent history">
            {commits.map(commit => (
              <View key={commit.oid} style={styles.commit}>
                <Text style={styles.commitSummary}>{commit.summary}</Text>
                <Text style={styles.muted}>
                  {shortOid(commit.oid)} · {commit.author?.name ?? 'unknown'}
                </Text>
              </View>
            ))}
          </Section>
        ) : null}

        {diffText ? (
          <Section title="Working tree diff preview">
            {diffText
              .split('\n')
              .slice(0, 100)
              .map((line, index) => (
                <Text key={`${index}-${line.length}`} style={styles.diff}>
                  {line || ' '}
                </Text>
              ))}
            {diffText.split('\n').length > 100 ? (
              <Text style={styles.muted}>
                Diff truncated for the prototype.
              </Text>
            ) : null}
          </Section>
        ) : null}

        <Text style={styles.note}>
          This prototype intentionally exercises repository listing, concurrent
          typed RPCs, branch data, history and diff output. It is an evaluation
          shell, not a production UI migration.
        </Text>
      </ScrollView>
    </View>
  )
}

const styles = StyleSheet.create({
  root: { flex: 1, backgroundColor: '#0d1117' },
  scroll: { flex: 1 },
  content: { padding: 28 },
  eyebrow: {
    color: '#58a6ff',
    fontSize: 13,
    fontWeight: '600',
    marginBottom: 12,
  },
  title: {
    color: '#f0f6fc',
    fontSize: 30,
    fontWeight: '700',
    marginBottom: 10,
  },
  description: {
    color: '#adbac7',
    fontSize: 15,
    lineHeight: 22,
    marginBottom: 18,
  },
  card: {
    backgroundColor: '#161b22',
    borderColor: '#30363d',
    borderRadius: 10,
    borderWidth: 1,
    padding: 16,
    marginBottom: 16,
  },
  label: {
    color: '#f0f6fc',
    fontSize: 14,
    fontWeight: '600',
    marginBottom: 8,
  },
  input: {
    backgroundColor: '#0d1117',
    borderColor: '#30363d',
    borderRadius: 6,
    borderWidth: 1,
    color: '#f0f6fc',
    fontSize: 14,
    paddingHorizontal: 10,
    paddingVertical: 8,
    marginBottom: 12,
  },
  button: {
    alignItems: 'center',
    backgroundColor: '#238636',
    borderRadius: 6,
    paddingHorizontal: 14,
    paddingVertical: 10,
    marginBottom: 12,
  },
  buttonText: { color: '#ffffff', fontSize: 14, fontWeight: '700' },
  status: { color: '#adbac7', fontSize: 14, lineHeight: 20 },
  section: {
    backgroundColor: '#161b22',
    borderColor: '#30363d',
    borderRadius: 10,
    borderWidth: 1,
    padding: 16,
    marginBottom: 16,
  },
  sectionTitle: {
    color: '#f0f6fc',
    fontSize: 17,
    fontWeight: '700',
    marginBottom: 10,
  },
  value: { color: '#adbac7', fontSize: 14, lineHeight: 21 },
  muted: { color: '#768390', fontSize: 13, lineHeight: 19 },
  repositoryItem: {
    borderColor: '#30363d',
    borderRadius: 8,
    borderWidth: 1,
    marginBottom: 8,
    padding: 10,
  },
  repositoryItemSelected: {
    backgroundColor: '#1f6feb33',
    borderColor: '#58a6ff',
  },
  repositoryName: { color: '#f0f6fc', fontSize: 14, fontWeight: '700' },
  repositoryPath: { color: '#768390', fontSize: 12, marginTop: 3 },
  currentBranch: { color: '#3fb950', fontSize: 14, lineHeight: 21 },
  commit: { marginBottom: 10 },
  commitSummary: { color: '#f0f6fc', fontSize: 14, fontWeight: '600' },
  diff: { color: '#adbac7', fontSize: 12, lineHeight: 17 },
  note: { color: '#768390', fontSize: 13, lineHeight: 19, marginBottom: 24 },
})
