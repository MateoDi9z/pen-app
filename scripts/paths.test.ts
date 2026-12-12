import { expect, test } from 'bun:test'
import { relativeFolder } from '../src/lib/format'

test('la carpeta elegida se guarda relativa y con separadores portátiles', () => {
  expect(relativeFolder('D:\\penapp\\workdir\\Grupo\\Repo', 'D:\\penapp\\workdir\\')).toBe('Grupo/Repo')
  expect(relativeFolder('/media/USB/Grupo/Repo/', '/media/USB')).toBe('Grupo/Repo')
  expect(relativeFolder('/media/USB2/Repo', '/media/USB')).toBeNull()
  expect(relativeFolder('D:\\repos', 'D:\\repos')).toBeNull()
})
