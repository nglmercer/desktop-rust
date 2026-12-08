import assert from 'node:assert'
import { beforeEach, describe, it } from 'vitest'
import { git } from '../../helpers/legacy-git'
import {
  addRemote,
  ensureRemoteBranchFetchTracking,
  removeRemote,
  setRemoteURL,
  updateRemoteHEAD,
} from '../../../src/lib/git/remote'
import { setupEmptyRepository } from '../../helpers/repositories'
import { isolateGitConfig } from '../../helpers/git-config'

describe('git/remote management', () => {
  beforeEach(isolateGitConfig)

  describe('updateRemoteHEAD', () => {
    for (const name of ['origin', '--remote']) {
      for (const isBackgroundTask of [false, true]) {
        it(`updates ${name} HEAD with background=${isBackgroundTask}`, async t => {
          const repository = await setupEmptyRepository(t)
          const upstream = await setupEmptyRepository(t, 'main')
          await git(
            ['commit', '--allow-empty', '-m', 'Initial commit'],
            upstream.path,
            'create upstream commit'
          )
          await git(
            ['branch', 'next'],
            upstream.path,
            'create next default branch'
          )
          await git(
            ['remote', 'add', '--', name, upstream.path],
            repository.path,
            'set up local upstream'
          )
          await git(
            [
              'fetch',
              '--',
              upstream.path,
              `+refs/heads/*:refs/remotes/${name}/*`,
            ],
            repository.path,
            'fetch local upstream branches'
          )
          const remote = { name, url: upstream.path }

          await updateRemoteHEAD(repository, remote, isBackgroundTask)

          const initial = await git(
            ['symbolic-ref', `refs/remotes/${name}/HEAD`],
            repository.path,
            'read initial remote HEAD'
          )
          assert.strictEqual(initial.stdout, `refs/remotes/${name}/main\n`)

          await git(
            ['symbolic-ref', 'HEAD', 'refs/heads/next'],
            upstream.path,
            'change upstream default branch'
          )
          await updateRemoteHEAD(repository, remote, isBackgroundTask)

          const updated = await git(
            ['symbolic-ref', `refs/remotes/${name}/HEAD`],
            repository.path,
            'read updated remote HEAD'
          )
          assert.strictEqual(updated.stdout, `refs/remotes/${name}/next\n`)
        })
      }

      it(`tolerates missing remote ${name}`, async t => {
        const repository = await setupEmptyRepository(t)
        await assert.doesNotReject(
          updateRemoteHEAD(repository, { name, url: repository.path }, false)
        )
      })
    }
  })

  describe('ensureRemoteBranchFetchTracking', () => {
    it('adds the missing publish refspec for a narrow clone', async t => {
      const repository = await setupEmptyRepository(t)
      await git(
        ['remote', 'add', '--', 'origin', '/upstream'],
        repository.path,
        'set up remote'
      )
      await git(
        [
          'config',
          '--replace-all',
          'remote.origin.fetch',
          '+refs/heads/fixture:refs/remotes/origin/fixture',
        ],
        repository.path,
        'narrow the origin fetch mapping'
      )

      await ensureRemoteBranchFetchTracking(repository, 'origin', 'main')

      const result = await git(
        ['config', '--get-all', 'remote.origin.fetch'],
        repository.path,
        'read origin fetch mappings'
      )
      assert.strictEqual(
        result.stdout,
        '+refs/heads/fixture:refs/remotes/origin/fixture\n+refs/heads/main:refs/remotes/origin/main\n'
      )
    })

    it('does not duplicate the standard wildcard refspec', async t => {
      const repository = await setupEmptyRepository(t)
      await git(
        ['remote', 'add', '--', 'origin', '/upstream'],
        repository.path,
        'set up remote'
      )

      await ensureRemoteBranchFetchTracking(repository, 'origin', 'main')

      const result = await git(
        ['config', '--get-all', 'remote.origin.fetch'],
        repository.path,
        'read origin fetch mappings'
      )
      assert.strictEqual(result.stdout, '+refs/heads/*:refs/remotes/origin/*\n')
    })
  })

  describe('setRemoteURL', () => {
    for (const name of ['origin', '--remote']) {
      for (const url of ['/path/with spaces/repository', '--push']) {
        it(`sets ${name} to URL ${url} literally`, async t => {
          const repository = await setupEmptyRepository(t)
          await git(
            ['remote', 'add', '--', name, '/original'],
            repository.path,
            'set up remote to update'
          )

          assert.strictEqual(await setRemoteURL(repository, name, url), true)

          const result = await git(
            ['config', '--get', `remote.${name}.url`],
            repository.path,
            'read updated remote URL'
          )
          assert.strictEqual(result.stdout.trim(), url)
        })
      }

      it(`rejects missing remote ${name}`, async t => {
        const repository = await setupEmptyRepository(t)
        await assert.rejects(setRemoteURL(repository, name, '/replacement'))
      })
    }
  })

  describe('removeRemote', () => {
    for (const name of ['origin', '--remote']) {
      it(`removes ${name} without changing other remotes`, async t => {
        const repository = await setupEmptyRepository(t)
        await git(
          ['remote', 'add', '--', name, '/repository'],
          repository.path,
          'set up remote to remove'
        )
        await git(
          ['remote', 'add', '--', 'retained', '/retained'],
          repository.path,
          'set up retained remote'
        )

        await removeRemote(repository, name)

        const result = await git(
          ['remote'],
          repository.path,
          'list remaining remotes'
        )
        assert.strictEqual(result.stdout, 'retained\n')
      })

      it(`ignores missing remote ${name}`, async t => {
        const repository = await setupEmptyRepository(t)
        await assert.doesNotReject(removeRemote(repository, name))
      })
    }
  })

  describe('addRemote', () => {
    for (const name of ['origin', '--remote']) {
      for (const url of ['/path/with spaces/repository', '--mirror']) {
        it(`adds ${name} with URL ${url} literally`, async t => {
          const repository = await setupEmptyRepository(t)

          assert.deepStrictEqual(await addRemote(repository, name, url), {
            name,
            url,
          })

          const result = await git(
            ['config', '--get', `remote.${name}.url`],
            repository.path,
            'read remote URL'
          )
          assert.strictEqual(result.stdout.trim(), url)
        })
      }
    }

    it('rejects duplicate remote names', async t => {
      const repository = await setupEmptyRepository(t)
      await addRemote(repository, 'origin', '/original')

      await assert.rejects(addRemote(repository, 'origin', '/replacement'))
      const result = await git(
        ['config', '--get', 'remote.origin.url'],
        repository.path,
        'read original remote URL'
      )
      assert.strictEqual(result.stdout.trim(), '/original')
    })
  })
})
